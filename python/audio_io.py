"""Load audio through the ffmpeg CLI.

This replaces GPT-SoVITS tools/my_utils.load_audio so the renamer does not
import gradio, pandas, or ffmpeg-python.
"""

import os
import subprocess

import numpy as np


def clean_path(path_str: str) -> str:
    if path_str.endswith(("\\", "/")):
        return clean_path(path_str[:-1])
    path_str = path_str.replace("/", os.sep).replace("\\", os.sep)
    return path_str.strip(" '\n\"\u202a")


def load_audio(file, sr: int) -> np.ndarray:
    file = clean_path(str(file))
    if not os.path.exists(file):
        raise RuntimeError(f"音声ファイルが見つかりません: {file}")
    cmd = [
        "ffmpeg",
        "-nostdin",
        "-threads",
        "0",
        "-i",
        file,
        "-f",
        "f32le",
        "-acodec",
        "pcm_f32le",
        "-ac",
        "1",
        "-ar",
        str(int(sr)),
        "-",
    ]
    try:
        proc = subprocess.run(cmd, capture_output=True, check=False)
    except FileNotFoundError as exc:
        raise RuntimeError("ffmpeg が PATH にありません。") from exc
    if proc.returncode != 0 or not proc.stdout:
        err = proc.stderr.decode("utf-8", errors="replace").strip()
        raise RuntimeError(f"音声の読み込みに失敗しました: {file}\n{err}")
    return np.frombuffer(proc.stdout, dtype=np.float32).copy()
