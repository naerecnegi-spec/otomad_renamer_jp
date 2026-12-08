use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Color32, RichText, Stroke};
use egui_extras::{Column, TableBuilder};

use crate::renamer::{play_wav_async, process_from_list_file, stop_wav, NamingFormat, RenameRow};
use crate::worker::{spawn_worker, WorkerConfig, WorkerEvent};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    SlicedFolder,
    LongAudioSlice,
    ListFile,
}

const WHISPER_MODELS: &[(&str, &str)] = &[
    ("large-v3-turbo", "large-v3-turbo"),
    ("kotoba-tech/kotoba-whisper-v2.0-faster", "kotoba-v2"),
    ("large-v3", "large-v3"),
    ("medium", "medium"),
    ("small", "small"),
    ("base", "base"),
    ("tiny", "tiny"),
];

enum InternalEvent {
    Worker(WorkerEvent),
    ListDone {
        message: String,
        rows: Vec<RenameRow>,
        output_folder: PathBuf,
    },
    ListError(String),
}

pub struct OtoMadRenamerApp {
    active_tab: ActiveTab,

    // Tab 1: Sliced Folder
    t1_input: String,
    t1_output: String,
    t1_format: NamingFormat,
    t1_model: String,
    t1_recursive: bool,

    // Tab 2: Slice + Transcribe
    t2_input: String,
    t2_output: String,
    t2_threshold: i32,
    t2_min_length: i32,
    t2_min_interval: i32,
    t2_max_sil_kept: i32,
    t2_max_length: i32,
    t2_format: NamingFormat,
    t2_model: String,

    // Tab 3: .list file
    t3_input: String,
    t3_wav_dir: String,
    t3_output: String,
    t3_format: NamingFormat,

    // Execution state
    is_processing: bool,
    progress_ratio: f32,
    status_text: String,
    logs: Vec<String>,
    rows: Vec<RenameRow>,
    search_filter: String,
    last_output_folder: Option<PathBuf>,
    playing_no: Option<usize>,

    tx: Sender<InternalEvent>,
    rx: Receiver<InternalEvent>,
    cancel_flag: Arc<AtomicBool>,
    active_child: Arc<Mutex<Option<Child>>>,
}

impl OtoMadRenamerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_japanese_fonts(&cc.egui_ctx);
        setup_dark_style(&cc.egui_ctx);

        let (tx, rx) = mpsc::channel();

        Self {
            active_tab: ActiveTab::SlicedFolder,
            t1_input: String::new(),
            t1_output: String::new(),
            t1_format: NamingFormat::Numbered,
            t1_model: "large-v3-turbo".to_string(),
            t1_recursive: false,

            t2_input: String::new(),
            t2_output: String::new(),
            t2_threshold: -34,
            t2_min_length: 2500,
            t2_min_interval: 300,
            t2_max_sil_kept: 500,
            t2_max_length: 0,
            t2_format: NamingFormat::Numbered,
            t2_model: "large-v3-turbo".to_string(),

            t3_input: String::new(),
            t3_wav_dir: String::new(),
            t3_output: String::new(),
            t3_format: NamingFormat::Numbered,

            is_processing: false,
            progress_ratio: 0.0,
            status_text: "準備完了: フォルダまたはファイルを指定して実行してください。".to_string(),
            logs: Vec::new(),
            rows: Vec::new(),
            search_filter: String::new(),
            last_output_folder: None,
            playing_no: None,

            tx,
            rx,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            active_child: Arc::new(Mutex::new(None)),
        }
    }

    fn resolve_output_dir(&self, raw: &str, prefix: &str) -> PathBuf {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        default_output_root().join(format!("{prefix}_{ts}"))
    }

    fn append_log(&mut self, msg: &str) {
        self.logs.push(msg.to_string());
        if self.logs.len() > 200 {
            let drain_count = self.logs.len() - 200;
            self.logs.drain(0..drain_count);
        }
    }

    fn start_tab1(&mut self, ctx: &egui::Context) {
        let input = self.t1_input.trim();
        if input.is_empty() || !Path::new(input).is_dir() {
            self.status_text = "❌ 有効な入力フォルダを指定してください。".to_string();
            return;
        }
        let output = self.resolve_output_dir(&self.t1_output, "renamed");
        self.t1_output = output.to_string_lossy().to_string();
        self.launch_worker(
            WorkerConfig::Folder {
                input: PathBuf::from(input),
                output,
                format: self.t1_format,
                model: self.t1_model.clone(),
                recursive: self.t1_recursive,
            },
            ctx,
        );
    }

    fn start_tab2(&mut self, ctx: &egui::Context) {
        let input = self.t2_input.trim();
        if input.is_empty() || !Path::new(input).is_file() {
            self.status_text = "❌ 有効な入力音声・動画ファイルを指定してください。".to_string();
            return;
        }
        let output = self.resolve_output_dir(&self.t2_output, "sliced");
        self.t2_output = output.to_string_lossy().to_string();
        self.launch_worker(
            WorkerConfig::Slice {
                input: PathBuf::from(input),
                output,
                threshold: self.t2_threshold,
                min_length: self.t2_min_length,
                min_interval: self.t2_min_interval,
                max_sil_kept: self.t2_max_sil_kept,
                max_length: self.t2_max_length,
                format: self.t2_format,
                model: self.t2_model.clone(),
            },
            ctx,
        );
    }

    fn start_tab3(&mut self, ctx: &egui::Context) {
        let input = self.t3_input.trim().to_string();
        if input.is_empty() || !Path::new(&input).is_file() {
            self.status_text = "❌ 有効な .list ファイルを指定してください。".to_string();
            return;
        }
        let wav_dir_raw = self.t3_wav_dir.trim().to_string();
        if !wav_dir_raw.is_empty() && !Path::new(&wav_dir_raw).is_dir() {
            self.status_text = "❌ 入力WAVフォルダが見つかりません。".to_string();
            return;
        }
        let output = self.resolve_output_dir(&self.t3_output, "from_list");
        self.t3_output = output.to_string_lossy().to_string();

        self.is_processing = true;
        self.progress_ratio = 0.2;
        self.status_text = "⚡ .list ファイルから高速リネームコピー中...".to_string();
        self.rows.clear();
        self.logs.clear();
        self.playing_no = None;
        stop_wav();

        let tx = self.tx.clone();
        let format = self.t3_format;
        let wav_dir = if wav_dir_raw.is_empty() {
            None
        } else {
            Some(PathBuf::from(wav_dir_raw))
        };
        let ctx_clone = ctx.clone();

        thread::spawn(move || {
            match process_from_list_file(Path::new(&input), wav_dir.as_deref(), &output, format) {
                Ok((message, rows)) => {
                    let _ = tx.send(InternalEvent::ListDone {
                        message,
                        rows,
                        output_folder: output,
                    });
                }
                Err(e) => {
                    let _ = tx.send(InternalEvent::ListError(e));
                }
            }
            ctx_clone.request_repaint();
        });
    }

    fn launch_worker(&mut self, config: WorkerConfig, ctx: &egui::Context) {
        self.is_processing = true;
        self.progress_ratio = 0.0;
        self.status_text = "🚀 Faster-Whisper ワーカーを起動中...".to_string();
        self.rows.clear();
        self.logs.clear();
        self.playing_no = None;
        stop_wav();

        self.cancel_flag.store(false, Ordering::Relaxed);

        let (w_tx, w_rx) = mpsc::channel();
        let app_tx = self.tx.clone();
        let ctx_fwd = ctx.clone();

        thread::spawn(move || {
            while let Ok(ev) = w_rx.recv() {
                let _ = app_tx.send(InternalEvent::Worker(ev));
                ctx_fwd.request_repaint();
            }
        });

        spawn_worker(
            config,
            w_tx,
            ctx.clone(),
            Arc::clone(&self.cancel_flag),
            Arc::clone(&self.active_child),
        );
    }

    fn cancel_worker(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.active_child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
        }
        self.status_text = "⏹ キャンセル要求を送信しました...".to_string();
    }

    fn poll_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                InternalEvent::Worker(we) => match we {
                    WorkerEvent::Status(msg) => {
                        self.status_text = msg.clone();
                        self.append_log(&msg);
                    }
                    WorkerEvent::Progress { ratio, desc } => {
                        self.progress_ratio = ratio.clamp(0.0, 1.0);
                        if !desc.is_empty() {
                            self.status_text = desc.clone();
                            self.append_log(&desc);
                        }
                    }
                    WorkerEvent::Done {
                        message,
                        results,
                        output_folder,
                    } => {
                        self.is_processing = false;
                        self.progress_ratio = 1.0;
                        self.status_text = message.clone();
                        self.append_log(&message);
                        self.last_output_folder = Some(output_folder.clone());
                        self.rows = results
                            .into_iter()
                            .map(|(no, renamed_name, text, orig_name)| {
                                let p = output_folder.join(&renamed_name);
                                RenameRow {
                                    no,
                                    renamed_name,
                                    text,
                                    orig_name,
                                    output_path: if p.exists() { Some(p) } else { None },
                                }
                            })
                            .collect();
                    }
                    WorkerEvent::Error(err) => {
                        self.is_processing = false;
                        self.status_text = format!("❌ エラー: {err}");
                        self.append_log(&format!("❌ {err}"));
                    }
                },
                InternalEvent::ListDone {
                    message,
                    rows,
                    output_folder,
                } => {
                    self.is_processing = false;
                    self.progress_ratio = 1.0;
                    self.status_text = message.clone();
                    self.append_log(&message);
                    self.last_output_folder = Some(output_folder);
                    self.rows = rows;
                }
                InternalEvent::ListError(err) => {
                    self.is_processing = false;
                    self.status_text = format!("❌ エラー: {err}");
                    self.append_log(&format!("❌ {err}"));
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(path) = dropped.first() {
            if path.is_dir() {
                if self.active_tab == ActiveTab::ListFile {
                    self.t3_wav_dir = path.to_string_lossy().to_string();
                } else {
                    self.active_tab = ActiveTab::SlicedFolder;
                    self.t1_input = path.to_string_lossy().to_string();
                }
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("list"))
            {
                self.active_tab = ActiveTab::ListFile;
                self.t3_input = path.to_string_lossy().to_string();
            } else if path.is_file() {
                self.active_tab = ActiveTab::LongAudioSlice;
                self.t2_input = path.to_string_lossy().to_string();
            }
        }
    }

    fn open_output_folder(&self) {
        let target = match self.active_tab {
            ActiveTab::SlicedFolder if !self.t1_output.trim().is_empty() => {
                Some(PathBuf::from(self.t1_output.trim()))
            }
            ActiveTab::LongAudioSlice if !self.t2_output.trim().is_empty() => {
                Some(PathBuf::from(self.t2_output.trim()))
            }
            ActiveTab::ListFile if !self.t3_output.trim().is_empty() => {
                Some(PathBuf::from(self.t3_output.trim()))
            }
            _ => self.last_output_folder.clone(),
        };

        let folder = target.unwrap_or_else(default_output_root);
        let _ = fs::create_dir_all(&folder);
        let _ = Command::new("explorer").arg(&folder).spawn();
    }
}

impl eframe::App for OtoMadRenamerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();
        self.handle_dropped_files(ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
            // Header
            ui.label(
                RichText::new("🎵 音MAD用 音声認識セリフリネームツール (Rust版)")
                    .size(20.0)
                    .strong(),
            );
            ui.label(
                RichText::new(
                    "ローカルFaster-Whisper (int8/GPU) で音声を文字起こしし、「001_セリフ.wav」形式で素材を一括出力します。フォルダ/ファイルのD&Dにも対応。",
                )
                .size(12.5)
                .color(Color32::from_gray(180)),
            );
            ui.add_space(8.0);

            // Tab bar
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut self.active_tab,
                    ActiveTab::SlicedFolder,
                    "📂 スライス済みフォルダの一括リネーム",
                );
                ui.selectable_value(
                    &mut self.active_tab,
                    ActiveTab::LongAudioSlice,
                    "✂️ 1本の長尺音声・動画から自動カット＆リネーム",
                );
                ui.selectable_value(
                    &mut self.active_tab,
                    ActiveTab::ListFile,
                    "📋 既存のリスト (.list) から瞬時にリネーム",
                );
            });
            ui.separator();

            // Active Tab Card
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgb(24, 28, 36))
                .corner_radius(8.0)
                .inner_margin(12.0)
                .show(ui, |ui| match self.active_tab {
                    ActiveTab::SlicedFolder => self.ui_tab1(ui, ctx),
                    ActiveTab::LongAudioSlice => self.ui_tab2(ui, ctx),
                    ActiveTab::ListFile => self.ui_tab3(ui, ctx),
                });

            ui.add_space(8.0);

            // Status + Progress bar
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgb(20, 24, 31))
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("📊 処理ステータス:").strong());
                        ui.label(&self.status_text);
                    });
                    ui.add_space(4.0);
                    ui.add(
                        egui::ProgressBar::new(self.progress_ratio)
                            .show_percentage()
                            .animate(self.is_processing),
                    );
                });

            ui.add_space(8.0);

            // Preview Table Header + Search + Stop audio
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("変換結果プレビュー ({}件)", self.rows.len())).strong(),
                );
                ui.add_space(12.0);
                ui.label("🔍 絞り込み:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_filter)
                        .desired_width(220.0)
                        .hint_text("セリフやファイル名で検索..."),
                );
                if self.playing_no.is_some() && ui.button("⏹ 再生停止").clicked() {
                    stop_wav();
                    self.playing_no = None;
                }
            });
            ui.add_space(4.0);

            // Table
            let filter_lower = self.search_filter.trim().to_lowercase();
            let filtered_rows: Vec<&RenameRow> = self
                .rows
                .iter()
                .filter(|r| {
                    filter_lower.is_empty()
                        || r.renamed_name.to_lowercase().contains(&filter_lower)
                        || r.text.to_lowercase().contains(&filter_lower)
                        || r.orig_name.to_lowercase().contains(&filter_lower)
                })
                .collect();

            let avail_height = ui.available_height().max(120.0);
            // Long filenames used to widen the columns past the window, which
            // pushed the listen button off the right edge. Fit every column
            // to the current window, and keep 試聴 at a fixed width.
            let col_gap = ui.spacing().item_spacing.x;
            let scroll_bar = ui.spacing().scroll.allocated_width();
            let table_w = (ui.available_width() - scroll_bar - 4.0).max(360.0);
            let no_w = 52.0;
            let listen_w = 64.0;
            let rest = (table_w - no_w - listen_w - col_gap * 4.0).max(240.0);
            let renamed_w = (rest * 0.34).floor();
            let orig_w = (rest * 0.26).floor();
            let text_w = (rest - renamed_w - orig_w).max(80.0);
            TableBuilder::new(ui)
                .striped(true)
                .resizable(false)
                .auto_shrink([false, false])
                .max_scroll_height(avail_height)
                .column(Column::exact(no_w))
                .column(Column::exact(renamed_w))
                .column(Column::exact(text_w))
                .column(Column::exact(orig_w))
                .column(Column::exact(listen_w))
                .header(24.0, |mut header| {
                    header.col(|ui| {
                        ui.strong("No");
                    });
                    header.col(|ui| {
                        ui.strong("リネーム後ファイル名");
                    });
                    header.col(|ui| {
                        ui.strong("セリフ（認識結果）");
                    });
                    header.col(|ui| {
                        ui.strong("元ファイル名");
                    });
                    header.col(|ui| {
                        ui.strong("試聴");
                    });
                })
                .body(|body| {
                    body.rows(24.0, filtered_rows.len(), |mut row| {
                        let item = filtered_rows[row.index()];
                        row.col(|ui| {
                            ui.label(format!("{:04}", item.no));
                        });
                        row.col(|ui| {
                            ui.label(&item.renamed_name);
                        });
                        row.col(|ui| {
                            ui.label(&item.text);
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(&item.orig_name)
                                    .color(Color32::from_gray(170)),
                            );
                        });
                        row.col(|ui| {
                            if let Some(wav_path) = &item.output_path {
                                let is_playing = self.playing_no == Some(item.no);
                                let btn_label = if is_playing { "🔊" } else { "▶" };
                                if ui.small_button(btn_label).clicked() {
                                    play_wav_async(wav_path);
                                    self.playing_no = Some(item.no);
                                }
                            } else {
                                ui.label("-");
                            }
                        });
                    });
                });
        });
    }
}

impl OtoMadRenamerApp {
    fn ui_tab1(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.columns(2, |cols| {
            cols[0].label(RichText::new("📁 入力フォルダパス").strong());
            if path_with_browse(
                &mut cols[0],
                &mut self.t1_input,
                "切り出し済みの WAV フォルダ",
            ) {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.t1_input = dir.to_string_lossy().to_string();
                }
            }

            cols[1].label(RichText::new("📂 出力先フォルダパス (空欄時は自動作成)").strong());
            if path_with_browse(
                &mut cols[1],
                &mut self.t1_output,
                "空欄時は output_otomad/ 内に自動作成",
            ) {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.t1_output = dir.to_string_lossy().to_string();
                }
            }
        });

        ui.add_space(8.0);
        ui.checkbox(
            &mut self.t1_recursive,
            "子フォルダ・孫フォルダの音声も集め、1つのフォルダにまとめる",
        );
        ui.label(
            RichText::new(
                "入力フォルダより下の階層にある WAV / MP3 / FLAC / OGG も対象にし、リネーム結果は出力先の1つのフォルダにまとめます。",
            )
            .size(12.0)
            .color(Color32::from_gray(160)),
        );

        ui.add_space(8.0);
        ui.columns(2, |cols| {
            cols[0].label(RichText::new("🏷 ファイル名形式").strong());
            cols[0].horizontal(|ui| {
                ui.radio_value(&mut self.t1_format, NamingFormat::Numbered, "001_セリフ");
                ui.radio_value(&mut self.t1_format, NamingFormat::TextOnly, "セリフ");
                ui.radio_value(&mut self.t1_format, NamingFormat::OrigAndText, "元名_セリフ");
            });

            cols[1].label(RichText::new("🧠 Whisperモデルサイズ").strong());
            cols[1].horizontal_wrapped(|ui| {
                for (model_id, label) in WHISPER_MODELS {
                    ui.radio_value(&mut self.t1_model, (*model_id).to_string(), *label);
                }
            });
        });

        ui.add_space(10.0);
        self.ui_action_buttons(ui, ctx, "🚀 ローカルGPUで文字起こし＆リネーム実行", ActiveTab::SlicedFolder);
    }

    fn ui_tab2(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.columns(2, |cols| {
            cols[0].label(RichText::new("🎬 入力動画・長尺音声ファイル").strong());
            if path_with_browse(
                &mut cols[0],
                &mut self.t2_input,
                "mp4 / wav / mp3 / flac などを選択 or D&D",
            ) {
                if let Some(file) = rfd::FileDialog::new().pick_file() {
                    self.t2_input = file.to_string_lossy().to_string();
                }
            }

            cols[1].label(RichText::new("📂 出力先フォルダパス (空欄時は自動作成)").strong());
            if path_with_browse(
                &mut cols[1],
                &mut self.t2_output,
                "空欄時は output_otomad/ 内に自動作成",
            ) {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.t2_output = dir.to_string_lossy().to_string();
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("無音とみなす音量");
            ui.add(egui::DragValue::new(&mut self.t2_threshold).range(-60..=-10).suffix(" dB"));
            ui.add_space(12.0);
            ui.label("無音が続いたら切る");
            drag_seconds(ui, &mut self.t2_min_interval, 50, 3000, 50.0);
            ui.add_space(12.0);
            ui.label("切り口に残す無音");
            drag_seconds(ui, &mut self.t2_max_sil_kept, 50, 3000, 50.0);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("これより短く切らない");
            drag_seconds(ui, &mut self.t2_min_length, 300, 60_000, 100.0);
            ui.add_space(12.0);
            ui.label("これより長ければ割る");
            drag_max_seconds(ui, &mut self.t2_max_length);
        });
        ui.label(
            RichText::new("秒で指定します。最長が「無制限」のあいだは、無音が来るまで1本のままです。")
                .size(12.0)
                .color(Color32::from_gray(160)),
        );
        if self.t2_min_length < self.t2_min_interval {
            self.t2_min_length = self.t2_min_interval;
        }
        if self.t2_max_length > 0 && self.t2_max_length < self.t2_min_length {
            self.t2_max_length = self.t2_min_length;
        }

        ui.add_space(8.0);
        ui.columns(2, |cols| {
            cols[0].label(RichText::new("🏷 ファイル名形式").strong());
            cols[0].horizontal(|ui| {
                ui.radio_value(&mut self.t2_format, NamingFormat::Numbered, "001_セリフ");
                ui.radio_value(&mut self.t2_format, NamingFormat::TextOnly, "セリフ");
                ui.radio_value(&mut self.t2_format, NamingFormat::OrigAndText, "元名_セリフ");
            });

            cols[1].label(RichText::new("🧠 Whisperモデルサイズ").strong());
            cols[1].horizontal_wrapped(|ui| {
                for (model_id, label) in WHISPER_MODELS {
                    ui.radio_value(&mut self.t2_model, (*model_id).to_string(), *label);
                }
            });
        });

        ui.add_space(10.0);
        self.ui_action_buttons(ui, ctx, "✂️ 自動カット＆文字起こしリネーム実行", ActiveTab::LongAudioSlice);
    }

    fn ui_tab3(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.columns(2, |cols| {
            cols[0].label(RichText::new("📋 既存の書き起こしリスト (.list)").strong());
            if path_with_browse(
                &mut cols[0],
                &mut self.t3_input,
                "wav_path|speaker|lang|text 形式の .list ファイル",
            ) {
                if let Some(file) = rfd::FileDialog::new()
                    .add_filter("List", &["list", "txt"])
                    .pick_file()
                {
                    self.t3_input = file.to_string_lossy().to_string();
                }
            }

            cols[1].label(RichText::new("📁 入力WAVフォルダ").strong());
            if path_with_browse(
                &mut cols[1],
                &mut self.t3_wav_dir,
                "リストのファイル名をこのフォルダから探す",
            ) {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.t3_wav_dir = dir.to_string_lossy().to_string();
                }
            }
        });

        ui.add_space(8.0);
        ui.label(RichText::new("📂 出力先フォルダパス (空欄時は自動作成)").strong());
        if path_with_browse(
            ui,
            &mut self.t3_output,
            "空欄時は output_otomad/ 内に自動作成",
        ) {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.t3_output = dir.to_string_lossy().to_string();
            }
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("🏷 ファイル名形式:").strong());
            ui.radio_value(&mut self.t3_format, NamingFormat::Numbered, "001_セリフ");
            ui.radio_value(&mut self.t3_format, NamingFormat::TextOnly, "セリフ");
            ui.radio_value(&mut self.t3_format, NamingFormat::OrigAndText, "元名_セリフ");
        });

        ui.add_space(10.0);
        self.ui_action_buttons(ui, ctx, "⚡ リストから高速リネーム実行 (Rustネイティブ)", ActiveTab::ListFile);
    }

    fn ui_action_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, run_label: &str, tab: ActiveTab) {
        let gap = ui.spacing().item_spacing.x;
        let height = 36.0;
        let open_w = 210.0;
        let cancel_w = if self.is_processing { 76.0 } else { 0.0 };
        let gaps = if self.is_processing { gap * 2.0 } else { gap };
        // Keep a few pixels inside the card so the folder button is not clipped.
        let run_w = (ui.available_width() - open_w - cancel_w - gaps - 8.0).max(80.0);

        ui.horizontal(|ui| {
            let run_btn = egui::Button::new(
                RichText::new(run_label)
                    .size(14.5)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(Color32::from_rgb(235, 105, 15));
            let run_clicked = ui
                .add_enabled_ui(!self.is_processing, |ui| ui.add_sized([run_w, height], run_btn))
                .inner
                .clicked();
            if run_clicked {
                match tab {
                    ActiveTab::SlicedFolder => self.start_tab1(ctx),
                    ActiveTab::LongAudioSlice => self.start_tab2(ctx),
                    ActiveTab::ListFile => self.start_tab3(ctx),
                }
            }

            if self.is_processing {
                let cancel_btn = egui::Button::new(RichText::new("⏹ 中断").color(Color32::WHITE))
                    .fill(Color32::from_rgb(180, 50, 50));
                if ui.add_sized([cancel_w, height], cancel_btn).clicked() {
                    self.cancel_worker();
                }
            }

            if ui
                .add_sized([open_w, height], egui::Button::new("📁 出力フォルダを開く"))
                .clicked()
            {
                self.open_output_folder();
            }
        });
        ui.add_space(4.0);
    }
}

fn default_output_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(repo) = dir.parent().and_then(|parent| parent.parent()) {
                if repo.join("Cargo.toml").is_file() {
                    return repo.join("output_otomad");
                }
            }
            return dir.join("output_otomad");
        }
    }
    PathBuf::from("output_otomad")
}

fn drag_seconds(ui: &mut egui::Ui, ms: &mut i32, min_ms: i32, max_ms: i32, speed_ms: f32) {
    let mut secs = *ms as f32 / 1000.0;
    let response = ui.add(
        egui::DragValue::new(&mut secs)
            .range((min_ms as f32 / 1000.0)..=(max_ms as f32 / 1000.0))
            .speed(speed_ms / 1000.0)
            .max_decimals(1)
            .suffix(" 秒"),
    );
    if response.changed() {
        let rounded = (secs * 1000.0).round();
        *ms = rounded.clamp(min_ms as f32, max_ms as f32) as i32;
    }
}

fn drag_max_seconds(ui: &mut egui::Ui, ms: &mut i32) {
    let mut secs = *ms as f32 / 1000.0;
    let response = ui.add(
        egui::DragValue::new(&mut secs)
            .range(0.0..=180.0)
            .speed(0.5)
            .custom_formatter(|value, _| {
                if value < 0.05 {
                    "無制限".to_string()
                } else {
                    format!("{value:.1} 秒")
                }
            })
            .custom_parser(|text| {
                let trimmed = text.trim().trim_end_matches('秒').trim();
                if trimmed.is_empty() || trimmed == "無制限" {
                    Some(0.0)
                } else {
                    trimmed.parse::<f64>().ok()
                }
            }),
    );
    if response.changed() {
        let rounded = (secs * 1000.0).round();
        *ms = if rounded < 50.0 {
            0
        } else {
            rounded.clamp(0.0, 180_000.0) as i32
        };
    }
}

fn path_with_browse(ui: &mut egui::Ui, value: &mut String, hint: &str) -> bool {
    let gap = ui.spacing().item_spacing.x;
    let btn_w = 76.0;
    let field_w = (ui.available_width() - btn_w - gap).max(48.0);
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(field_w)
                .hint_text(hint),
        );
        clicked = ui
            .add_sized([btn_w, 24.0], egui::Button::new("参照..."))
            .clicked();
    });
    clicked
}

fn setup_japanese_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let font_candidates = [
        r"C:\Windows\Fonts\YuGothM.ttc",
        r"C:\Windows\Fonts\meiryo.ttc",
        r"C:\Windows\Fonts\msgothic.ttc",
    ];

    for path in font_candidates {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert("jp_font".to_owned(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "jp_font".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, "jp_font".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

fn setup_dark_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(13, 17, 23);
    visuals.window_fill = Color32::from_rgb(13, 17, 23);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(48, 54, 61));
    ctx.set_visuals(visuals);
}
