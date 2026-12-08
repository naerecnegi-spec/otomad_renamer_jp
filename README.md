# 音MAD用 セリフ自動リネーム

切ってある WAV、または長い動画・音声を、Whisper で書き起こしてファイル名にします。GPT-SoVITS の学習リスト（`.list`）も同時に出します。

GUI は Rust（egui）、文字起こしと無音カットは同梱の Python ワーカーです。対応環境は Windows です。

## できること

- **切り出し済みフォルダ**: WAV / MP3 / FLAC / OGG を書き起こしてリネームする。チェックを入れると、子フォルダより下も集めて1つの出力フォルダにまとめる
- **長尺を自動カット**: 動画や長い音声を無音で切ってから書き起こす。長さは秒で指定する
- **リストからリネーム**: 既存の `.list` と WAV フォルダから、文字起こし済みの名前でコピーする
- ファイル名は `001_セリフ`、`セリフ`、`元名_セリフ` から選べる
- 結果フォルダに `mapping.txt`、`mapping.csv`、`slicer.list` を書く
- モデルはキャッシュに無いときだけ Hugging Face から取り、2回目以降は再ダウンロードしない

`slicer.list` の1行は GPT-SoVITS の形式です。

```text
WAVの絶対パス|話者名|ja|セリフ
```

話者名は出力フォルダの名前です。`1-get-text.py` の `--inp_text` にこのファイルを渡せます。

## 必要なもの

- Windows 10 / 11
- [Rust](https://www.rust-lang.org/)（stable）
- Python 3.10 以上
- PATH が通った [ffmpeg](https://ffmpeg.org/)
- NVIDIA GPU があると CUDA の int8 で動く。読めないときは CPU の int8 に落ちる

## セットアップ

```bat
git clone https://github.com/naerecnegi-spec/otomad_renamer_jp.git
cd otomad_renamer_jp
pip install -r requirements.txt
cargo build --release
起動_音MAD音声認識リネームツール.bat
```

Python が複数あるときは、起動前に `OTOMAD_PYTHON` へ使う `python.exe` のフルパスを入れてください。未設定のときは `%LOCALAPPDATA%\Programs\Python\Python310\python.exe` を優先し、無ければ `python` を使います。

出力先を空欄にすると、リポジトリ直下の `output_otomad\` に時刻付きフォルダを作ります。

## モデル

初期選択は `large-v3-turbo` です。画面の名前と、実際に読む Hugging Face のモデルは次のとおりです。

| 画面 | モデル |
| --- | --- |
| large-v3-turbo | `large-v3-turbo`（初期） |
| kotoba-v2 | `kotoba-tech/kotoba-whisper-v2.0-faster` |
| large-v3 | `large-v3` |
| medium / small / base / tiny | 同名の faster-whisper モデル |

重みはこのリポジトリに含まれません。初回だけ Hugging Face のキャッシュ（通常は `%USERPROFILE%\.cache\huggingface\hub`）へ保存されます。

### kotoba-v2 とノート PC

kotoba-v2 は faster-whisper の int8 で、音声は 1 本ずつ処理します。重みは float16 で約 1.5 GB（約 7.6 億パラメータ）です。

GPU で使うときの目安は NVIDIA の VRAM 4 GB です。実行中に使うのはそのうちおよそ 2〜2.5 GB で、GTX 1050 Ti の 4 GB には収まります。この数字は、faster-whisper 公式の large-v2 int8 実測（約 2.9 GB）と、kotoba-v2 の重みが large の約半分であることから出した見積もりです。

| 環境 | kotoba-v2 |
| --- | --- |
| NVIDIA 4 GB 以上（1050 Ti、1650、3050 など） | 目安。他の GPU アプリは閉じておく |
| NVIDIA 3 GB | 空いていれば載ることが多い。ブラウザや配信と同居すると CPU に落ちる |
| NVIDIA 2 GB（MX150、MX250、1050 の 2GB 版など） | GPU では厳しい。CPU で処理する |
| Intel / AMD の内蔵 GPU だけ | CUDA では使わない。CPU で処理する |
| GPU なし、またはドライバが古い | CPU の int8。失敗ではなく、デスクトップより時間がかかる |

CPU のときはメインメモリ 16 GB あると安心です。8 GB でも単体なら載りますが、ブラウザを開いたままは苦しくなります。ノート PC でも処理自体は止まりません。

## フォルダ

```text
起動_音MAD音声認識リネームツール.bat
Cargo.toml
requirements.txt
src/            GUI
python/
  otomad_worker.py
  otomad_renamer_core.py
  audio_io.py    ffmpeg で音声を読む
  slicer2.py     無音カット
```

`target/` と Whisper の重みはコミットしません。exe は自分の位置から上へ辿って `python\otomad_worker.py` を探します。

## クレジット

無音カットの `python/slicer2.py` は [openvpi/audio-slicer](https://github.com/openvpi/audio-slicer) のアルゴリズムで、GPT-SoVITS の `tools/slicer2.py` から Slicer クラスだけを同梱しています。ライセンスは MIT です。文字起こしは [faster-whisper](https://github.com/SYSTRAN/faster-whisper) を使っています。
