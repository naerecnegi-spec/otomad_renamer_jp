use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;

use serde::Deserialize;

use crate::renamer::NamingFormat;

#[derive(Clone, Debug)]
pub enum WorkerConfig {
    Folder {
        input: PathBuf,
        output: PathBuf,
        format: NamingFormat,
        model: String,
        /// Also take audio in child and grandchild folders, and write every
        /// renamed file into the single output folder.
        recursive: bool,
    },
    Slice {
        input: PathBuf,
        output: PathBuf,
        threshold: i32,
        min_length: i32,
        min_interval: i32,
        max_sil_kept: i32,
        max_length: i32,
        format: NamingFormat,
        model: String,
    },
}

#[derive(Clone, Debug)]
pub enum WorkerEvent {
    Status(String),
    Progress {
        ratio: f32,
        desc: String,
    },
    Done {
        message: String,
        results: Vec<(usize, String, String, String)>,
        output_folder: PathBuf,
    },
    Error(String),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawWorkerMsg {
    Status {
        message: String,
    },
    Progress {
        ratio: f32,
        #[serde(default)]
        desc: String,
    },
    Done {
        message: String,
        results: Vec<(usize, String, String, String)>,
    },
    Error {
        message: String,
    },
}

pub fn find_python_exe() -> String {
    if let Some(from_env) = std::env::var_os("OTOMAD_PYTHON") {
        let path = PathBuf::from(from_env);
        if path.is_file() {
            return path.to_string_lossy().to_string();
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let preferred = PathBuf::from(local).join(r"Programs\Python\Python310\python.exe");
        if preferred.is_file() {
            return preferred.to_string_lossy().to_string();
        }
    }
    "python".to_string()
}

fn push_worker_candidates(candidates: &mut Vec<PathBuf>, dir: &Path) {
    candidates.push(dir.join("python").join("otomad_worker.py"));
    candidates.push(dir.join("otomad_worker.py"));
}

pub fn find_worker_script() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut cursor = exe.parent().map(Path::to_path_buf);
        for _ in 0..5 {
            let Some(dir) = cursor else { break };
            push_worker_candidates(&mut candidates, &dir);
            cursor = dir.parent().map(Path::to_path_buf);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        push_worker_candidates(&mut candidates, &cwd);
        if let Some(parent) = cwd.parent() {
            push_worker_candidates(&mut candidates, parent);
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::find_worker_script;

    #[test]
    fn worker_script_lives_in_python_dir() {
        let found = find_worker_script().expect("python/otomad_worker.py");
        let text = found.to_string_lossy().replace('\\', "/");
        assert!(
            text.ends_with("python/otomad_worker.py"),
            "{text}"
        );
    }
}

pub fn spawn_worker(
    config: WorkerConfig,
    tx: Sender<WorkerEvent>,
    ctx: eframe::egui::Context,
    cancel_flag: Arc<AtomicBool>,
    active_child: Arc<Mutex<Option<Child>>>,
) {
    thread::spawn(move || {
        let Some(script_path) = find_worker_script() else {
            let _ = tx.send(WorkerEvent::Error(
                "otomad_worker.py が見つかりませんでした。".to_string(),
            ));
            ctx.request_repaint();
            return;
        };

        let python = find_python_exe();
        let mut cmd = Command::new(&python);
        cmd.arg("-u").arg(&script_path);

        let output_folder = match &config {
            WorkerConfig::Folder {
                input,
                output,
                format,
                model,
                recursive,
            } => {
                cmd.arg("folder")
                    .arg("--input")
                    .arg(input)
                    .arg("--output")
                    .arg(output)
                    .arg("--format")
                    .arg(format.as_str())
                    .arg("--model")
                    .arg(model);
                if *recursive {
                    cmd.arg("--recursive");
                }
                output.clone()
            }
            WorkerConfig::Slice {
                input,
                output,
                threshold,
                min_length,
                min_interval,
                max_sil_kept,
                max_length,
                format,
                model,
            } => {
                cmd.arg("slice")
                    .arg("--input")
                    .arg(input)
                    .arg("--output")
                    .arg(output)
                    .arg("--threshold")
                    .arg(threshold.to_string())
                    .arg("--min-length")
                    .arg(min_length.to_string())
                    .arg("--min-interval")
                    .arg(min_interval.to_string())
                    .arg("--max-sil-kept")
                    .arg(max_sil_kept.to_string())
                    .arg("--max-length")
                    .arg(max_length.to_string())
                    .arg("--format")
                    .arg(format.as_str())
                    .arg("--model")
                    .arg(model);
                output.clone()
            }
        };

        cmd.env("PYTHONUTF8", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!(
                    "Python ワーカーの起動に失敗しました: {e}"
                )));
                ctx.request_repaint();
                return;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        {
            if let Ok(mut guard) = active_child.lock() {
                *guard = Some(child);
            }
        }

        // Collect stderr in background
        let stderr_handle = thread::spawn(move || {
            let mut err_buf = String::new();
            if let Some(err) = stderr {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    err_buf.push_str(&line);
                    err_buf.push('\n');
                }
            }
            err_buf
        });

        let mut received_terminal = false;
        if let Some(out) = stdout {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if cancel_flag.load(Ordering::Relaxed) {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(msg) = serde_json::from_str::<RawWorkerMsg>(trimmed) {
                    match msg {
                        RawWorkerMsg::Status { message } => {
                            let _ = tx.send(WorkerEvent::Status(message));
                        }
                        RawWorkerMsg::Progress { ratio, desc } => {
                            let _ = tx.send(WorkerEvent::Progress { ratio, desc });
                        }
                        RawWorkerMsg::Done { message, results } => {
                            received_terminal = true;
                            let _ = tx.send(WorkerEvent::Done {
                                message,
                                results,
                                output_folder: output_folder.clone(),
                            });
                        }
                        RawWorkerMsg::Error { message } => {
                            received_terminal = true;
                            let _ = tx.send(WorkerEvent::Error(message));
                        }
                    }
                    ctx.request_repaint();
                } else {
                    let _ = tx.send(WorkerEvent::Status(trimmed.to_string()));
                    ctx.request_repaint();
                }
            }
        }

        let exit_status = {
            let mut guard = active_child.lock().ok();
            guard.as_mut().and_then(|g| g.take()).and_then(|mut c| c.wait().ok())
        };
        let err_text = stderr_handle.join().unwrap_or_default();

        if cancel_flag.load(Ordering::Relaxed) {
            let _ = tx.send(WorkerEvent::Error("処理を中断しました。".to_string()));
        } else if !received_terminal {
            let code = exit_status
                .and_then(|s| s.code())
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let detail = if err_text.trim().is_empty() {
                format!("ワーカーが予期せず終了しました (code: {code})")
            } else {
                format!("ワーカーエラー (code: {code}):\n{}", err_text.trim())
            };
            let _ = tx.send(WorkerEvent::Error(detail));
        }

        ctx.request_repaint();
    });
}
