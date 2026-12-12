#!/usr/bin/env python3
"""Place the component XML in a user IBus component directory."""
import argparse
import os
from pathlib import Path
import shlex
import xml.etree.ElementTree as ET


def install(binary, directory, models=None):
    command = [str(binary.resolve()), "--ibus-engine"]
    if models is not None:
        command = ["env", f"TALKTYPE_MODELS_DIR={models.resolve()}", *command]
    tree = ET.parse(Path(__file__).with_name("talktype.xml"))
    tree.find("exec").text = shlex.join(command)
    directory.mkdir(parents=True, exist_ok=True)
    dest = directory / "talktype.xml"
    tree.write(dest, encoding="UTF-8", xml_declaration=True)
    return dest


def main():
    default = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="built talktype-dictate executable")
    parser.add_argument("--models", type=Path, help="override the binary's default models directory")
    parser.add_argument("--directory", type=Path, default=default / "ibus/component")
    args = parser.parse_args()
    if not args.binary.is_file() or not os.access(args.binary, os.X_OK):
        parser.error("binary must be an executable file")
    print(install(args.binary, args.directory, args.models))


if __name__ == "__main__":
    main()
