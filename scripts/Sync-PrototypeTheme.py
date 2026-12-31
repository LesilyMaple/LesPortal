"""Embed the GPUI Kit theme set into LesPortal's offline design prototype."""

import json
from pathlib import Path


def main() -> None:
    root = Path(__file__).resolve().parents[1]
    design_dir = root / "archive/设计原型"
    theme_path = root / "crates/ui/resources/lesportal-pane-theme.json"
    prototype_path = design_dir / "07_主界面交互原型.html"

    theme = json.loads(theme_path.read_text(encoding="utf-8"))
    embedded = json.dumps(theme, ensure_ascii=False, indent=2)
    # The template is parsed as HTML before its content is read as JSON.
    embedded = embedded.replace("&", r"\u0026").replace("<", r"\u003c")

    html = prototype_path.read_bytes()
    marker = b'<template id="lp-theme-set">'
    start = html.index(marker) + len(marker)
    end = html.index(b"</template>", start)
    newline = b"\r\n" if html[start:].startswith(b"\r\n") else b"\n"
    payload = newline + embedded.encode("utf-8").replace(b"\n", newline) + newline
    if payload != html[start:end]:
        prototype_path.write_bytes(html[:start] + payload + html[end:])


if __name__ == "__main__":
    main()
