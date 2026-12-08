from faster_whisper import WhisperModel  # 何よりも先に読み込む
from faster_whisper.utils import download_model

import os
import re
import sys
import csv
import shutil
import traceback
import numpy as np
from scipy.io import wavfile

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPT_DIR not in sys.path:
    sys.path.insert(0, SCRIPT_DIR)

from audio_io import load_audio
from slicer2 import Slicer

# Global whisper model cache
_whisper_model = None
_current_model_size = None

def ensure_model_cached(model_size, status_cb=None):
    """Return a local model directory. Contact Hugging Face only when it is missing."""
    try:
        return download_model(model_size, local_files_only=True)
    except Exception:
        msg = f"📥 {model_size} は未取得です。Hugging Face から初回だけダウンロードします..."
        print(f"[ASR] {msg}", flush=True)
        if status_cb:
            status_cb(msg)
        return download_model(model_size, local_files_only=False)


def get_whisper_model(model_size="small", device="cuda", status_cb=None):
    global _whisper_model, _current_model_size
    if _whisper_model is None or _current_model_size != model_size:
        compute_type = "int8"
        model_path = ensure_model_cached(model_size, status_cb=status_cb)
        msg = f"🧠 Faster-Whisper ({model_size}) をキャッシュから {device} ({compute_type}) にロード中..."
        print(f"[ASR] {msg}", flush=True)
        if status_cb:
            status_cb(msg)

        try:
            _whisper_model = WhisperModel(model_path, device=device, compute_type=compute_type)
        except Exception as e:
            print(f"[ASR] GPU load failed ({e}), falling back to CPU...", flush=True)
            if status_cb:
                status_cb("⚠️ GPU読み込み失敗。CPU (int8) で再試行中...")
            _whisper_model = WhisperModel(model_path, device="cpu", compute_type="int8")

        _current_model_size = model_size
        done_msg = f"✅ Faster-Whisper ({model_size}) ロード完了！"
        print(f"[ASR] {done_msg}", flush=True)
        if status_cb:
            status_cb(done_msg)

    return _whisper_model

def sanitize_filename(text, max_len=50):
    if not text:
        return "unnamed"
    text = text.replace("\r", " ").replace("\n", " ").strip()
    cleaned = re.sub(r'[\\/*?:"<>|]', '_', text)
    cleaned = re.sub(r'[\s_]+', '_', cleaned).strip('_')
    if not cleaned:
        cleaned = "speech"
    if len(cleaned) > max_len:
        cleaned = cleaned[:max_len].rstrip('_')
    return cleaned

def transcribe_audio(whisper_model, audio_path):
    segments, info = whisper_model.transcribe(
        audio_path,
        language="ja",
        beam_size=5,
        best_of=5,
        temperature=0.0,
        vad_filter=False,
        condition_on_previous_text=False,
    )
    full_text = "".join(s.text for s in segments).strip()
    return full_text

AUDIO_EXTENSIONS = (".wav", ".mp3", ".flac", ".ogg")


def _is_same_or_under(path, root):
    path_abs = os.path.normcase(os.path.abspath(path))
    root_abs = os.path.normcase(os.path.abspath(root))
    if path_abs == root_abs:
        return True
    try:
        return os.path.commonpath([path_abs, root_abs]) == root_abs
    except ValueError:
        return False


def collect_audio_files(input_folder, recursive=False, exclude_dir=None):
    """List audio files as (label, absolute path), sorted by label.

    Without recursive, only files sitting directly in input_folder are
    returned and label is the file name. With recursive, child folders,
    grandchild folders, and anything deeper are included. label is then
    the relative path with forward slashes, so the mapping can show where
    each file came from after they are flattened into one folder.

    exclude_dir is skipped only when it is inside input_folder. That keeps
    an output folder placed under the input from being picked up again.
    """
    input_abs = os.path.abspath(input_folder)
    exclude_abs = None
    if exclude_dir and recursive and _is_same_or_under(exclude_dir, input_abs):
        candidate = os.path.abspath(exclude_dir)
        if os.path.normcase(candidate) != os.path.normcase(input_abs):
            exclude_abs = candidate

    found = []

    def add_from(dirpath, names):
        for name in names:
            if not name.lower().endswith(AUDIO_EXTENSIONS):
                continue
            path = os.path.join(dirpath, name)
            if not os.path.isfile(path):
                continue
            if exclude_abs and _is_same_or_under(path, exclude_abs):
                continue
            if recursive:
                label = os.path.relpath(path, input_abs).replace("\\", "/")
            else:
                label = name
            found.append((label, os.path.abspath(path)))

    if not recursive:
        try:
            add_from(input_abs, os.listdir(input_abs))
        except OSError:
            return []
    else:
        for dirpath, dirnames, filenames in os.walk(input_abs):
            if exclude_abs and _is_same_or_under(dirpath, exclude_abs):
                dirnames[:] = []
                continue
            if exclude_abs:
                dirnames[:] = [
                    d
                    for d in dirnames
                    if not _is_same_or_under(os.path.join(dirpath, d), exclude_abs)
                ]
            add_from(dirpath, filenames)

    found.sort(key=lambda item: item[0])
    return found


def process_sliced_folder(input_folder, output_folder, naming_format="001_セリフ", model_size="small", progress=None, status_cb=None, recursive=False):
    os.makedirs(output_folder, exist_ok=True)
    whisper_model = get_whisper_model(model_size=model_size, device="cuda", status_cb=status_cb)

    files = collect_audio_files(
        input_folder,
        recursive=recursive,
        exclude_dir=output_folder,
    )
    total = len(files)
    if total == 0:
        return "入力フォルダに音声ファイルが見つかりませんでした。", []

    results = []
    used_names = {}

    for idx, (label, src_path) in enumerate(files):
        if progress is not None:
            try:
                progress((idx + 1) / total, desc=f"認識中 ({idx+1}/{total}): {label[:40]}...")
            except Exception:
                try:
                    progress((idx + 1) / total)
                except Exception:
                    pass

        text = transcribe_audio(whisper_model, src_path)
        safe_text = sanitize_filename(text)
        
        # Format filename
        prefix_num = f"{idx+1:04d}"
        orig_stem = os.path.splitext(os.path.basename(src_path))[0]
        if naming_format == "001_セリフ":
            target_base = f"{prefix_num}_{safe_text}"
        elif naming_format == "セリフ":
            target_base = safe_text
        elif naming_format == "元名_セリフ":
            target_base = f"{orig_stem}_{safe_text}"
        else:
            target_base = f"{prefix_num}_{safe_text}"

        # Deduplicate
        count = used_names.get(target_base, 0)
        used_names[target_base] = count + 1
        if count > 0:
            final_name = f"{target_base}_{count}.wav"
        else:
            final_name = f"{target_base}.wav"

        dst_path = os.path.join(output_folder, final_name)
        shutil.copy2(src_path, dst_path)

        results.append([idx + 1, final_name, text, label])

    # Save mapping file
    mapping_txt = os.path.join(output_folder, "mapping.txt")
    mapping_csv = os.path.join(output_folder, "mapping.csv")

    with open(mapping_txt, "w", encoding="utf-8") as ft, open(mapping_csv, "w", encoding="utf-8-sig", newline="") as fc:
        writer = csv.writer(fc)
        writer.writerow(["No", "リネーム後ファイル名", "セリフ（書き起こし）", "元ファイル名"])
        ft.write(f"=== 音MAD用音声認識リネーム結果 ({total}件) ===\n\n")

        for r in results:
            writer.writerow(r)
            ft.write(f"[{r[0]:04d}] {r[1]} -> 「{r[2]}」 (元: {r[3]})\n")

    list_path = write_gpt_sovits_list(output_folder, results)
    scope = " 子フォルダ・孫フォルダも含めて、1つのフォルダにまとめました。" if recursive else ""
    return (
        f"🎉 完了！全 {total} 件の音声を '{output_folder}' に書き起こし＆リネーム出力しました。{scope}\n"
        f"GPT-SoVITS用リスト: {list_path}（話者名はフォルダ名、言語は ja）"
    ), results

def write_gpt_sovits_list(output_folder, results, speaker=None, language="ja"):
    """Write path|speaker|language|text for GPT-SoVITS 1-get-text.py.

    The first field is the absolute path of the renamed wav. Training still
    works when inp_wav_dir is set, because that step uses the file name only.
    """
    if not speaker:
        speaker = os.path.basename(os.path.normpath(output_folder)) or "speaker"
    speaker = speaker.replace("|", "_").replace("\n", " ").replace("\r", " ").strip() or "speaker"
    language = (language or "ja").strip() or "ja"
    list_path = os.path.join(output_folder, "slicer.list")
    with open(list_path, "w", encoding="utf-8", newline="\n") as f:
        for row in results:
            final_name = row[1]
            text = (row[2] or "").replace("\r", " ").replace("\n", " ").replace("|", " ").strip()
            wav_path = os.path.abspath(os.path.join(output_folder, final_name))
            f.write(f"{wav_path}|{speaker}|{language}|{text}\n")
    return list_path


# エイリアス
process_folder = process_sliced_folder

def _slice_audio(chunk, begin, end):
    if getattr(chunk, "ndim", 1) > 1:
        return chunk[:, begin:end]
    return chunk[begin:end]


def cap_long_slices(chunks, sr, max_ms, threshold_db=-34):
    """Split a slice that runs longer than max_ms.

    Prefer the last real pause before the limit. If the line never goes quiet,
    cut at the quietest moment in the final 1.5 s. max_ms <= 0 keeps the
    slicer's own cuts.
    """
    if not max_ms or int(max_ms) <= 0:
        return chunks
    max_samples = int(sr * int(max_ms) / 1000)
    if max_samples < int(sr * 0.2):
        return chunks
    threshold = 10 ** (float(threshold_db) / 20.0)
    hop = max(int(sr * 0.01), 1)
    capped = []
    for item in chunks:
        if not isinstance(item, (list, tuple)) or len(item) != 3:
            capped.append(item)
            continue
        chunk, start, end = item
        mono = chunk.mean(axis=0) if getattr(chunk, "ndim", 1) > 1 else chunk
        n = int(len(mono))
        if n <= max_samples:
            capped.append([chunk, int(start), int(end)])
            continue
        pos = 0
        while pos < n:
            remain = n - pos
            if remain <= max_samples:
                capped.append([_slice_audio(chunk, pos, n), int(start) + pos, int(start) + n])
                break
            window_end = pos + max_samples
            search_from = pos + min(int(sr * 0.3), max_samples // 3)
            last_silence = None
            tail_from = max(search_from, window_end - int(sr * 1.5))
            best_tail = window_end
            best_tail_rms = None
            i = search_from
            while i < window_end:
                j = min(window_end, i + hop)
                frame = mono[i:j]
                rms = float(np.sqrt(np.mean(np.square(frame)))) if len(frame) else 1.0
                if rms < threshold:
                    last_silence = j
                if i >= tail_from and (best_tail_rms is None or rms <= best_tail_rms):
                    best_tail_rms = rms
                    best_tail = j
                i += hop
            cut = int(last_silence if last_silence else best_tail)
            if cut <= pos:
                cut = window_end
            capped.append([_slice_audio(chunk, pos, cut), int(start) + pos, int(start) + cut])
            pos = cut
    return capped


def slice_and_transcribe(input_file, output_folder, threshold=-34, min_length=2500, min_interval=300, max_sil_kept=500, max_length=0, naming_format="001_セリフ", model_size="small", progress=None, status_cb=None):
    os.makedirs(output_folder, exist_ok=True)
    temp_slice_dir = os.path.join(output_folder, "_temp_slices")
    os.makedirs(temp_slice_dir, exist_ok=True)

    if progress is not None:
        progress(0.05, desc="音声ファイルを読み込み＆カット中...")

    slicer = Slicer(
        sr=32000,
        threshold=int(threshold),
        min_length=int(min_length),
        min_interval=int(min_interval),
        hop_size=10,
        max_sil_kept=int(max_sil_kept),
    )

    audio = load_audio(input_file, 32000)
    name = os.path.splitext(os.path.basename(input_file))[0]
    slice_idx = 0
    chunks = cap_long_slices(slicer.slice(audio), 32000, max_length, threshold)

    for chunk, start, end in chunks:
        slice_idx += 1
        tmp_max = np.abs(chunk).max()
        if tmp_max > 1:
            chunk /= tmp_max
        chunk_scaled = (chunk * 32767).astype(np.int16)
        slice_path = os.path.join(temp_slice_dir, f"{name}_{slice_idx:04d}_{start}_{end}.wav")
        wavfile.write(slice_path, 32000, chunk_scaled)

    if slice_idx == 0:
        return "切り出し可能な音声セグメントが見つかりませんでした。", []

    # Now transcribe the slices
    msg, results = process_sliced_folder(temp_slice_dir, output_folder, naming_format, model_size, progress, status_cb=status_cb)
    
    try:
        shutil.rmtree(temp_slice_dir)
    except:
        pass

    list_path = os.path.join(output_folder, "slicer.list")
    return (
        f"🎉 分割完了（{slice_idx}件）＆ 文字起こしリネーム完了！\n"
        f"保存先: {output_folder}\n"
        f"GPT-SoVITS用リスト: {list_path}"
    ), results

process_single_file_slice_and_rename = slice_and_transcribe

def process_from_list_file(list_path, output_folder, naming_format="001_セリフ"):
    os.makedirs(output_folder, exist_ok=True)
    results = []
    used_names = {}
    
    with open(list_path, "r", encoding="utf-8") as f:
        lines = [line.strip() for line in f if line.strip()]
        
    idx = 0
    for line in lines:
        parts = line.split("|")
        if len(parts) >= 4:
            src_wav = parts[0]
            text = parts[3]
            if not os.path.exists(src_wav):
                continue
            idx += 1
            safe_text = sanitize_filename(text)
            orig_name = os.path.basename(src_wav)
            
            prefix_num = f"{idx:04d}"
            if naming_format == "001_セリフ":
                target_base = f"{prefix_num}_{safe_text}"
            elif naming_format == "セリフ":
                target_base = safe_text
            elif naming_format == "元名_セリフ":
                orig_stem = os.path.splitext(orig_name)[0]
                target_base = f"{orig_stem}_{safe_text}"
            else:
                target_base = f"{prefix_num}_{safe_text}"

            count = used_names.get(target_base, 0)
            used_names[target_base] = count + 1
            final_name = f"{target_base}_{count}.wav" if count > 0 else f"{target_base}.wav"
            
            dst_path = os.path.join(output_folder, final_name)
            shutil.copy2(src_wav, dst_path)
            results.append([idx, final_name, text, orig_name])

    return f"⚡ リストから {len(results)} 件のファイルをリネームコピーしました。", results
