import argparse
import json
import os
import sys
import traceback

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(encoding="utf-8", line_buffering=True)

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPT_DIR not in sys.path:
    sys.path.insert(0, SCRIPT_DIR)

import otomad_renamer_core as core


def emit(payload: dict) -> None:
    print(json.dumps(payload, ensure_ascii=False), flush=True)


def main() -> int:
    parser = argparse.ArgumentParser(description="OtoMAD Renamer headless worker")
    sub = parser.add_subparsers(dest="mode", required=True)

    p_folder = sub.add_parser("folder")
    p_folder.add_argument("--input", required=True)
    p_folder.add_argument("--output", required=True)
    p_folder.add_argument("--format", default="001_セリフ")
    p_folder.add_argument("--model", default="large-v3-turbo")
    p_folder.add_argument(
        "--recursive",
        action="store_true",
        help="子フォルダ・孫フォルダ以降の音声も集め、出力先の1フォルダにまとめる",
    )

    p_slice = sub.add_parser("slice")
    p_slice.add_argument("--input", required=True)
    p_slice.add_argument("--output", required=True)
    p_slice.add_argument("--threshold", type=int, default=-34)
    p_slice.add_argument("--min-length", type=int, default=2500)
    p_slice.add_argument("--min-interval", type=int, default=300)
    p_slice.add_argument("--max-sil-kept", type=int, default=500)
    p_slice.add_argument("--max-length", type=int, default=0)
    p_slice.add_argument("--format", default="001_セリフ")
    p_slice.add_argument("--model", default="large-v3-turbo")

    args = parser.parse_args()

    def on_status(msg: str) -> None:
        emit({"type": "status", "message": str(msg)})

    def on_progress(ratio: float, desc: str = "") -> None:
        emit({"type": "progress", "ratio": float(ratio), "desc": str(desc)})

    try:
        if args.mode == "folder":
            msg, results = core.process_sliced_folder(
                input_folder=args.input,
                output_folder=args.output,
                naming_format=args.format,
                model_size=args.model,
                progress=on_progress,
                status_cb=on_status,
                recursive=args.recursive,
            )
        else:
            msg, results = core.slice_and_transcribe(
                input_file=args.input,
                output_folder=args.output,
                threshold=args.threshold,
                min_length=args.min_length,
                min_interval=args.min_interval,
                max_sil_kept=args.max_sil_kept,
                max_length=args.max_length,
                naming_format=args.format,
                model_size=args.model,
                progress=on_progress,
                status_cb=on_status,
            )

        emit({
            "type": "done",
            "message": msg,
            "results": results,
        })
        return 0
    except Exception as exc:
        emit({
            "type": "error",
            "message": f"{exc}\n{traceback.format_exc()}",
        })
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
