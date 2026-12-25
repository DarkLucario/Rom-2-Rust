"""rom2rust home: a local start page with the commands, past intakes, the setup check, and where time and data went."""
import datetime
from html import escape

from pipeline import flame
from pipeline.common import *
from pipeline.doctor import checks

STYLE = """:root{color-scheme:light dark;--b:#f8f8f8;--c:#fff;--i:#171717;--m:#666;--l:#ddd}@media (prefers-color-scheme:dark){:root{--b:#0c0c0c;--c:#191919;--i:#efefef;--m:#9c9c9c;--l:#303030}}
body{margin:0 auto;max-width:1100px;padding:28px;background:var(--b);color:var(--i);font:16px/1.5 system-ui,sans-serif}section,article{background:var(--c);border:1px solid var(--l);border-radius:12px;padding:18px;margin:0 0 18px}
h1,h2{margin:0 0 12px}h2{font-size:18px}table{border-collapse:collapse;width:100%}td{padding:5px 12px 5px 0;border-top:1px solid var(--l);overflow-wrap:anywhere}pre{overflow:auto;font-size:13px;margin:0}p{color:var(--m)}"""


def make():
    from rom2rust import HELP
    rows = ''.join('<tr>' + ''.join(f'<td>{escape(x)}</td>' for x in row) + '</tr>' for row in checks())
    seen = []
    for path in sorted((OUTPUT / 'intake').glob('*/reference.json'), key=lambda p: -p.stat().st_mtime)[:20]:
        ref = read_json(path)
        seen.append(f'<tr><td><a href="{escape(path.parent.as_uri())}">{escape(ref["label"])}</a></td><td>{escape(ref["platform_name"])}</td><td>{escape(ref["strategy"])}</td></tr>')
    page = f'<!DOCTYPE html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Rom-2-Rust</title><style>{STYLE}</style><h1>Rom-2-Rust</h1>'
    page += f'<p>{datetime.datetime.now():%Y-%m-%d %H:%M}. Run <code>rom2rust home</code> again for a new look.</p>'
    page += flame.page(flame.show(OUTPUT / 'flame')).decode()
    page += '<article><h2>Looked at so far</h2>' + (f'<table>{"".join(seen)}</table>' if seen else '<p>Nothing yet. Start with: rom2rust intake FILE</p>') + '</article>'
    page += f'<article><h2>Setup</h2><table>{rows}</table></article><article><h2>Commands</h2><pre>{escape(HELP)}</pre></article></html>'
    OUTPUT.mkdir(parents=True, exist_ok=True)
    (OUTPUT / 'Start.html').write_text(page, 'utf-8')
    return OUTPUT / 'Start.html'
