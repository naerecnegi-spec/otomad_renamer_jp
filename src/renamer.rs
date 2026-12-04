use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NamingFormat {
    Numbered,
    TextOnly,
    OrigAndText,
}

impl NamingFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            NamingFormat::Numbered => "001_セリフ",
            NamingFormat::TextOnly => "セリフ",
            NamingFormat::OrigAndText => "元名_セリフ",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RenameRow {
    pub no: usize,
    pub renamed_name: String,
    pub text: String,
    pub orig_name: String,
    pub output_path: Option<PathBuf>,
}

/// Sanitize recognized text into a Windows-safe filename stem.
pub fn sanitize_filename(text: &str, max_chars: usize) -> String {
    let trimmed = text.replace(['\r', '\n'], " ");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return "unnamed".to_string();
    }

    let replaced: String = trimmed
        .chars()
        .map(|c| match c {
            '\\' | '/' | '*' | '?' | ':' | '"' | '<' | '>' | '|' => '_',
            c if c.is_whitespace() => '_',
            c => c,
        })
        .collect();

    let mut collapsed = String::with_capacity(replaced.len());
    let mut prev_underscore = false;
    for c in replaced.chars() {
        if c == '_' {
            if !prev_underscore {
                collapsed.push('_');
            }
            prev_underscore = true;
        } else {
            collapsed.push(c);
            prev_underscore = false;
        }
    }

    let cleaned = collapsed.trim_matches('_');
    if cleaned.is_empty() {
        return "speech".to_string();
    }

    let truncated: String = cleaned.chars().take(max_chars).collect();
    let final_stem = truncated.trim_end_matches('_');
    if final_stem.is_empty() {
        "speech".to_string()
    } else {
        final_stem.to_string()
    }
}

pub fn build_target_base(
    idx: usize,
    safe_text: &str,
    orig_filename: &str,
    format: NamingFormat,
) -> String {
    match format {
        NamingFormat::Numbered => format!("{idx:04}_{safe_text}"),
        NamingFormat::TextOnly => safe_text.to_string(),
        NamingFormat::OrigAndText => {
            let stem = Path::new(orig_filename)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("audio");
            format!("{stem}_{safe_text}")
        }
    }
}

/// Find the wav named in a GPT-SoVITS list line.
/// A filled wav folder is checked first, then the path as written, then the
/// folder that contains the list.
pub fn resolve_list_wav(raw: &str, wav_dir: Option<&Path>, list_dir: &Path) -> Option<PathBuf> {
    let raw = raw.trim().trim_matches(['"', '\'']);
    if raw.is_empty() {
        return None;
    }
    let as_written = PathBuf::from(raw);
    let file_name = as_written.file_name()?;

    let mut candidates = Vec::new();
    if let Some(dir) = wav_dir {
        candidates.push(dir.join(file_name));
        if !as_written.is_absolute() {
            candidates.push(dir.join(&as_written));
        }
    }
    candidates.push(as_written.clone());
    candidates.push(list_dir.join(file_name));
    if !as_written.is_absolute() {
        candidates.push(list_dir.join(&as_written));
    }

    candidates.into_iter().find(|path| path.is_file())
}

pub fn process_from_list_file(
    list_path: &Path,
    wav_dir: Option<&Path>,
    output_folder: &Path,
    format: NamingFormat,
) -> Result<(String, Vec<RenameRow>), String> {
    if !list_path.exists() {
        return Err(format!("リストファイルが見つかりません: {}", list_path.display()));
    }

    if let Some(dir) = wav_dir {
        if !dir.is_dir() {
            return Err(format!("入力WAVフォルダが見つかりません: {}", dir.display()));
        }
    }

    fs::create_dir_all(output_folder)
        .map_err(|e| format!("出力フォルダの作成に失敗しました: {e}"))?;

    let file = File::open(list_path)
        .map_err(|e| format!("リストファイルを開けませんでした: {e}"))?;
    let reader = BufReader::new(file);

    let list_dir = list_path.parent().unwrap_or_else(|| Path::new("."));
    let mut results = Vec::new();
    let mut used_names: HashMap<String, usize> = HashMap::new();
    let mut idx = 0usize;
    let mut missing = 0usize;

    for line_res in reader.lines() {
        let line = line_res.map_err(|e| format!("行の読み込みに失敗: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let parts: Vec<&str> = trimmed.split('|').collect();
        if parts.len() < 4 {
            continue;
        }

        let text = parts[3].trim();
        let Some(src_wav) = resolve_list_wav(parts[0], wav_dir, list_dir) else {
            missing += 1;
            continue;
        };

        idx += 1;
        let safe_text = sanitize_filename(text, 50);
        let orig_name = src_wav
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown.wav")
            .to_string();

        let target_base = build_target_base(idx, &safe_text, &orig_name, format);
        let count = used_names.entry(target_base.clone()).or_insert(0);
        let final_name = if *count > 0 {
            format!("{target_base}_{}.wav", *count)
        } else {
            format!("{target_base}.wav")
        };
        *count += 1;

        let dst_path = output_folder.join(&final_name);
        fs::copy(&src_wav, &dst_path)
            .map_err(|e| format!("ファイルコピー失敗 ({}): {e}", src_wav.display()))?;

        results.push(RenameRow {
            no: idx,
            renamed_name: final_name,
            text: text.to_string(),
            orig_name,
            output_path: Some(dst_path),
        });
    }

    write_mapping_files(output_folder, &results)?;

    let mut message = format!(
        "⚡ リストから {} 件のファイルを '{}' にリネームコピーしました。",
        results.len(),
        output_folder.display()
    );
    if missing > 0 {
        message.push_str(&format!(" 見つからなかった音声: {missing} 件。"));
    }

    Ok((message, results))
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

pub fn write_mapping_files(output_folder: &Path, rows: &[RenameRow]) -> Result<(), String> {
    let mapping_txt = output_folder.join("mapping.txt");
    let mapping_csv = output_folder.join("mapping.csv");

    let mut ft = File::create(&mapping_txt)
        .map_err(|e| format!("mapping.txt 作成失敗: {e}"))?;
    writeln!(ft, "=== 音MAD用音声認識リネーム結果 ({}件) ===\n", rows.len())
        .map_err(|e| format!("mapping.txt 書込失敗: {e}"))?;

    let mut fc = File::create(&mapping_csv)
        .map_err(|e| format!("mapping.csv 作成失敗: {e}"))?;
    // UTF-8 BOM for Excel compatibility
    fc.write_all(&[0xEF, 0xBB, 0xBF])
        .map_err(|e| format!("mapping.csv BOM書込失敗: {e}"))?;
    writeln!(fc, "No,リネーム後ファイル名,セリフ（書き起こし）,元ファイル名")
        .map_err(|e| format!("mapping.csv ヘッダ書込失敗: {e}"))?;

    for r in rows {
        writeln!(
            ft,
            "[{:04}] {} -> 「{}」 (元: {})",
            r.no, r.renamed_name, r.text, r.orig_name
        )
        .map_err(|e| format!("mapping.txt 書込失敗: {e}"))?;

        writeln!(
            fc,
            "{},{},{},{}",
            r.no,
            csv_escape(&r.renamed_name),
            csv_escape(&r.text),
            csv_escape(&r.orig_name)
        )
        .map_err(|e| format!("mapping.csv 書込失敗: {e}"))?;
    }

    Ok(())
}

#[cfg(target_os = "windows")]
#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(pszSound: *const u16, hmod: *mut std::ffi::c_void, fdwSound: u32) -> i32;
}

pub fn play_wav_async(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        const SND_ASYNC: u32 = 0x0001;
        const SND_NODEFAULT: u32 = 0x0002;
        const SND_FILENAME: u32 = 0x00020000;

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            PlaySoundW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                SND_ASYNC | SND_NODEFAULT | SND_FILENAME,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = path;
}

pub fn stop_wav() {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("   ", 50), "unnamed");
        assert_eq!(sanitize_filename("???///", 50), "speech");
        assert_eq!(
            sanitize_filename("えっ、マジで!?\nそんなの:あり?", 50),
            "えっ、マジで!_そんなの_あり"
        );
        let long = "あ".repeat(60);
        assert_eq!(sanitize_filename(&long, 50).chars().count(), 50);
    }

    #[test]
    fn test_build_target_base() {
        assert_eq!(
            build_target_base(3, "こんにちは", "voice_01.wav", NamingFormat::Numbered),
            "0003_こんにちは"
        );
        assert_eq!(
            build_target_base(3, "こんにちは", "voice_01.wav", NamingFormat::TextOnly),
            "こんにちは"
        );
        assert_eq!(
            build_target_base(3, "こんにちは", "voice_01.wav", NamingFormat::OrigAndText),
            "voice_01_こんにちは"
        );
    }

    #[test]
    fn test_process_from_list_file() {
        let tmp = std::env::temp_dir().join("otomad_renamer_rs_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let wav1 = tmp.join("a.wav");
        let wav2 = tmp.join("b.wav");
        fs::write(&wav1, b"RIFF0000").unwrap();
        fs::write(&wav2, b"RIFF1111").unwrap();

        let list_path = tmp.join("sample.list");
        let list_content = format!(
            "{}|spk|ja|同じセリフ\n{}|spk|ja|同じセリフ\n",
            wav1.display(),
            wav2.display()
        );
        fs::write(&list_path, list_content).unwrap();

        let out_dir = tmp.join("out");
        let (msg, rows) =
            process_from_list_file(&list_path, None, &out_dir, NamingFormat::TextOnly).unwrap();

        assert!(msg.contains("2 件"));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].renamed_name, "同じセリフ.wav");
        assert_eq!(rows[1].renamed_name, "同じセリフ_1.wav");
        assert!(out_dir.join("同じセリフ.wav").exists());
        assert!(out_dir.join("同じセリフ_1.wav").exists());
        assert!(out_dir.join("mapping.txt").exists());
        assert!(out_dir.join("mapping.csv").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn list_rename_uses_wav_folder_when_path_is_only_a_name() {
        let root = std::env::temp_dir().join(format!("renamer_list_{}", std::process::id()));
        let wavs = root.join("wavs");
        let out = root.join("out");
        fs::create_dir_all(&wavs).unwrap();
        fs::write(wavs.join("0001.wav"), b"RIFF").unwrap();
        let list = root.join("sample.list");
        fs::write(
            &list,
            "0001.wav|staygold|ja|こんにちは\nD:\\nowhere\\0002.wav|staygold|ja|欠番\n",
        )
        .unwrap();

        let (message, rows) =
            process_from_list_file(&list, Some(wavs.as_path()), &out, NamingFormat::Numbered)
                .unwrap();

        assert_eq!(rows.len(), 1, "{message}");
        assert!(message.contains("見つからなかった音声: 1"));
        assert!(out.join(&rows[0].renamed_name).is_file());
        let _ = fs::remove_dir_all(root);
    }
}
