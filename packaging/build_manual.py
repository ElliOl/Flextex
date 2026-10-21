#!/usr/bin/env python3
"""Build a one-file manual for the release zips: docs/manual/index.html with every image
embedded, as a complete page that opens from disk. The demo video stays a file beside it.

    python3 packaging/build_manual.py <out dir>   ->  <out dir>/Flextex-Manual.html + flextex-demo.mp4
"""
import base64
import pathlib
import re
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "docs" / "manual"
TYPES = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg"}


def inline(m):
    attr, path = m.group(1), m.group(2)
    f = SRC / path
    data = base64.b64encode(f.read_bytes()).decode()
    return f'{attr}="data:{TYPES[f.suffix.lower()]};base64,{data}"'


def main():
    out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".")
    out.mkdir(parents=True, exist_ok=True)
    page = (SRC / "index.html").read_text(encoding="utf-8")
    # the page is written for the artifact host, which adds the document around it:
    # its head is everything up to the end of the style block, the rest is the body
    head, body = page.split("</style>", 1)
    head = head.replace('<meta name="claude:viewport-fit-sides" content="cover">\n', "")
    head = head.replace('<meta charset="utf-8">\n', "")
    body = re.sub(r'(src|poster)="(img/[^"]+)"', inline, body)
    body = body.replace(' loading="lazy"', "")  # everything is in the file already
    html = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
{head}
/* what the artifact host adds around the page */
body {{ margin: 0; }}
img {{ max-width: 100%; }}
[hidden] {{ display: none !important; }}
</style>
</head>
<body>{body}
</body>
</html>
"""
    (out / "Flextex-Manual.html").write_text(html, encoding="utf-8")
    shutil.copy2(SRC / "flextex-demo.mp4", out / "flextex-demo.mp4")
    print(f"{out / 'Flextex-Manual.html'}  ({len(html.encode()) / 1e6:.1f} MB) + flextex-demo.mp4")


if __name__ == "__main__":
    main()
