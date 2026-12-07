"""Builds the five UI-rework mockups (HTML) and renders them to PNG.

    python docs/design/ui-rework/build.py          # write the HTML files
    python docs/design/ui-rework/build.py --png    # and render PNGs with headless Chrome/Edge

The mockups use only the fonts the engine already has (crates/resincore-text/data/fonts:
Noto Sans, Noto Sans Thai, Sarabun, all Regular; bold is synthetic, as in the engine). No
box-shadow, no gradient: the display list has neither. Rounded corners stand for anti-aliased
`fill_path` shapes, which the chrome icons already use.
"""

import functools
import http.server
import os
import pathlib
import shutil
import subprocess
import sys
import threading

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
W, H = 1280, 800

FONTS = """
@font-face { font-family: 'Noto Sans'; src: url('../../../crates/resincore-text/data/fonts/NotoSans-Regular.ttf'); }
@font-face { font-family: 'Noto Sans Thai'; src: url('../../../crates/resincore-text/data/fonts/NotoSansThai-Regular.ttf'); }
@font-face { font-family: 'Sarabun'; src: url('../../../crates/resincore-text/data/fonts/Sarabun-Regular.ttf'); }
"""

BASE_CSS = FONTS + f"""
* {{ box-sizing: border-box; margin: 0; padding: 0; }}
html, body {{ width: {W}px; height: {H}px; overflow: hidden; background: #888; }}
body {{ font-family: 'Noto Sans', 'Noto Sans Thai', sans-serif; font-size: 13px; color: #202124;
       -webkit-font-smoothing: antialiased; }}
.win {{ position: relative; width: {W}px; height: {H}px; display: flex; flex-direction: column; overflow: hidden; }}
svg.i {{ width: 16px; height: 16px; flex: none; fill: none; stroke: currentColor; stroke-width: 1.8;
        stroke-linecap: round; stroke-linejoin: round; }}
.fav {{ width: 16px; height: 16px; border-radius: 4px; flex: none; color: #fff; font-size: 10px;
       line-height: 16px; text-align: center; }}
.ell {{ white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
.grow {{ flex: 1; min-width: 0; }}
/* Native Windows 11 caption, for mockups that keep the OS title bar. */
.oscap {{ height: 32px; flex: none; display: flex; align-items: center; background: #EEF0F3;
         font-size: 12px; color: #333; padding-left: 12px; gap: 8px; }}
.oscap .cb {{ width: 46px; height: 32px; display: flex; align-items: center; justify-content: center; }}
.oscap .cb svg {{ width: 10px; height: 10px; stroke-width: 1; }}
"""

ICONS = {
    "back": '<path d="M19 12H5M11 6l-6 6 6 6"/>',
    "fwd": '<path d="M5 12h14M13 6l6 6-6 6"/>',
    "reload": '<path d="M19 12a7 7 0 1 1-2.05-4.95"/><path d="M19 4v4h-4"/>',
    "stop": '<path d="M6 6l12 12M18 6L6 18"/>',
    "close": '<path d="M7 7l10 10M17 7L7 17"/>',
    "plus": '<path d="M12 5v14M5 12h14"/>',
    "star": '<path d="M12 4l2.5 5 5.5.8-4 3.9.9 5.5-4.9-2.6-4.9 2.6.9-5.5-4-3.9 5.5-.8z"/>',
    "lock": '<rect x="6" y="11" width="12" height="9" rx="1.5"/><path d="M9 11V8a3 3 0 0 1 6 0v3"/>',
    "dl": '<path d="M12 4v11M7 10l5 5 5-5M5 20h14"/>',
    "menu": '<circle cx="12" cy="5.5" r=".8"/><circle cx="12" cy="12" r=".8"/><circle cx="12" cy="18.5" r=".8"/>',
    "search": '<circle cx="11" cy="11" r="6"/><path d="M20 20l-4.5-4.5"/>',
    "side": '<rect x="4" y="5" width="16" height="14" rx="2"/><path d="M10 5v14"/>',
    "hist": '<path d="M4 12a8 8 0 1 0 2.3-5.7"/><path d="M4 5v4h4M12 8v4l3 2"/>',
    "book": '<path d="M6 4h12v16l-6-4-6 4z"/>',
    "shield": '<path d="M12 4l7 3v5c0 4-3 7-7 8-4-1-7-4-7-8V7z"/>',
    "min": '<path d="M2 6h8"/>',
    "max": '<rect x="2" y="2" width="8" height="8"/>',
    "x": '<path d="M2 2l8 8M10 2l-8 8"/>',
    "file": '<path d="M7 3h7l4 4v14H7z"/><path d="M14 3v4h4"/>',
    "up": '<path d="M12 20V6M6 12l6-6 6 6"/>',
    "folder": '<path d="M3 7h6l2 2h10v10H3z"/>',
    "home": '<path d="M4 11l8-7 8 7v9H4z"/>',
    "ext": '<path d="M9 15l10-10M13 5h6v6M19 14v5H5V5h5"/>',
}


def icon(name, cls="i", style=""):
    st = f' style="{style}"' if style else ""
    return f'<svg class="{cls}" viewBox="0 0 24 24"{st}>{ICONS[name]}</svg>'


def fav(letter, color):
    return f'<span class="fav" style="background:{color}">{letter}</span>'


def oscap(title):
    return f"""<div class="oscap"><span style="width:16px;height:16px;border-radius:4px;background:#C9782A"></span>
<span class="grow ell">{title}</span>
<span class="cb">{icon('min')}</span><span class="cb">{icon('max')}</span><span class="cb">{icon('x')}</span></div>"""


TABS = [
    # (favicon letter, colour, title, state)
    ("M", "#2F6FD6", "Mail — กล่องจดหมาย", "pinned"),
    ("T", "#C9782A", "คู่มือเที่ยวตลาดน้ำอัมพวา", "active"),
    ("R", "#6B4C9A", "std::vec::Vec — Rust", ""),
    ("S", "#2E8B57", "สูตรต้มยำกุ้งน้ำข้น ก็ได้ไม่ยาก", "loading"),
    ("H", "#5F6368", "ประวัติ — resincore://history", ""),
]

# The page itself is the same in every mockup, so only the chrome differs.
PAGE_CSS = """
.pg { background: #fff; color: #1f2328; height: 100%; overflow: hidden; font-family: 'Noto Sans', 'Noto Sans Thai', sans-serif; }
.pg .hero { background: #1F5E57; color: #fff; padding: 26px 40px 22px; }
.pg .hero .kick { font-size: 12px; letter-spacing: .08em; opacity: .8; }
.pg .hero h1 { font-weight: normal; font-size: 30px; line-height: 1.5; margin-top: 4px; }
.pg .body { display: flex; gap: 28px; padding: 22px 40px; }
.pg .col { flex: 1; min-width: 0; }
.pg p { font-size: 15px; line-height: 1.75; margin-bottom: 12px; }
.pg .en { color: #57606a; font-size: 14px; }
.pg .tiles { display: flex; gap: 12px; margin-top: 6px; }
.pg .tile { flex: 1; height: 120px; border-radius: 6px; }
.pg .aside { width: 260px; flex: none; border-left: 1px solid #e5e7ea; padding-left: 24px; font-size: 14px; line-height: 1.9; }
.pg .aside b { font-weight: normal; color: #1F5E57; }
"""

PAGE = """<div class="pg">
<div class="hero"><div class="kick">TRAVEL.EXAMPLE · คู่มือเที่ยว</div>
<h1>ตลาดน้ำอัมพวา: เที่ยวเย็นวันศุกร์ ชิมก๋วยเตี๋ยวเรือ</h1></div>
<div class="body"><div class="col">
<p>ตลาดน้ำอัมพวาเปิดเฉพาะวันศุกร์ถึงอาทิตย์ ช่วงบ่ายสามโมงถึงสองทุ่ม นั่งเรือชมหิ่งห้อยได้หลังพระอาทิตย์ตก ค่าเรือประมาณคนละ ๖๐ บาท ควรไปถึงก่อนห้าโมงเย็นเพื่อหาที่จอดรถ</p>
<p class="en">Amphawa floating market opens Friday to Sunday afternoons. Firefly boat tours leave after sunset; arrive before 5 pm to find parking.</p>
<div class="tiles"><div class="tile" style="background:#E3B866"></div><div class="tile" style="background:#7FB3A8"></div><div class="tile" style="background:#D97B5A"></div></div>
</div><div class="aside"><b>ในหน้านี้</b><br>การเดินทาง · Getting there<br>ร้านอร่อย ๑๒ ร้าน<br>ล่องเรือชมหิ่งห้อย<br>ที่พักริมน้ำ · Homestays</div></div></div>"""

URL_HOST = "travel.example"
URL_PATH = "/th/amphawa?ref=ข่าว"


def page_html(title, css, body, extra_head=""):
    return f"""<!DOCTYPE html>
<html lang="th"><head><meta charset="utf-8"><title>{title}</title>
<style>{BASE_CSS}{PAGE_CSS}{css}</style>{extra_head}</head>
<body>{body}</body></html>
"""


# --------------------------------------------------------------------------------------------
# 1. Refined: tabs in the caption bar, amber accent, the same structure as today.
# --------------------------------------------------------------------------------------------

def m1():
    css = """
.strip { height: 42px; flex: none; background: #E7E2DA; display: flex; align-items: flex-end; padding-left: 8px; }
.tab { height: 34px; display: flex; align-items: center; gap: 8px; padding: 0 10px 0 12px; width: 220px;
       font-size: 12.5px; color: #4a4640; border-radius: 8px 8px 0 0; position: relative; }
.tab + .tab:not(.on)::before { content: ''; position: absolute; left: 0; top: 9px; height: 16px; width: 1px; background: #C9C1B5; }
.tab.on + .tab::before { display: none; }
.tab.on { background: #FCFBF9; color: #1f1d1a; }
.tab.pin { width: 44px; justify-content: center; padding: 0; }
.tab .x { color: #7a746b; }
.newt { width: 30px; height: 30px; margin: 0 0 2px 6px; display: flex; align-items: center; justify-content: center; color: #4a4640; border-radius: 6px; }
.caps { margin-left: auto; align-self: flex-start; display: flex; }
.caps span { width: 46px; height: 32px; display: flex; align-items: center; justify-content: center; color: #333; }
.caps svg { width: 10px; height: 10px; stroke-width: 1; }
.tb { height: 44px; flex: none; background: #FCFBF9; display: flex; align-items: center; gap: 4px; padding: 0 8px; border-bottom: 1px solid #E4DED4; }
.btn { width: 32px; height: 32px; border-radius: 16px; display: flex; align-items: center; justify-content: center; color: #3c3a36; }
.btn.off { color: #c2bcb2; }
.addr { flex: 1; height: 34px; margin: 0 6px; border-radius: 17px; background: #F0ECE6; display: flex; align-items: center; gap: 8px; padding: 0 6px 0 14px; font-size: 14px; }
.addr .host { color: #1f1d1a; } .addr .path { color: #8a8378; }
.addr .lock { color: #5d7f3a; }
.star { color: #C9782A; }
.dlb { color: #C9782A; position: relative; }
.dlb::after { content: ''; position: absolute; right: 6px; bottom: 6px; width: 6px; height: 6px; border-radius: 3px; background: #C9782A; }
.content { flex: 1; min-height: 0; }
.bar { height: 40px; flex: none; background: #F4F0EA; border-top: 1px solid #E4DED4; display: flex; align-items: center; gap: 10px; padding: 0 12px; font-size: 13px; }
.chip { display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 12px 0 8px; border: 1px solid #DCD4C8; border-radius: 6px; background: #FCFBF9; }
.chip .sub { color: #8a8378; font-size: 12px; }
.prog { width: 90px; height: 4px; background: #E4DED4; border-radius: 2px; overflow: hidden; }
.prog i { display: block; width: 62%; height: 100%; background: #C9782A; }
.link { color: #9A5B14; }
.loadline { height: 2px; background: transparent; flex: none; position: relative; margin-top: -2px; }
.spin { width: 14px; height: 14px; border-radius: 7px; border: 2px solid #EBD9C2; border-top-color: #C9782A; flex: none; }
"""
    tabs = []
    for letter, color, title, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="tab pin">{fav(letter, color)}</div>')
            continue
        lead = '<span class="spin"></span>' if st == "loading" else fav(letter, color)
        tabs.append(f'<div class="tab{" on" if st == "active" else ""}">{lead}<span class="grow ell">{title}</span><span class="x">{icon("close", style="width:14px;height:14px")}</span></div>')
    body = f"""<div class="win">
<div class="strip">{''.join(tabs)}<div class="newt">{icon('plus')}</div>
<div class="caps"><span>{icon('min')}</span><span>{icon('max')}</span><span>{icon('x')}</span></div></div>
<div class="tb"><span class="btn">{icon('back')}</span><span class="btn off">{icon('fwd')}</span><span class="btn">{icon('reload')}</span>
<div class="addr"><span class="lock">{icon('lock', style='width:14px;height:14px')}</span><span class="grow ell"><span class="host">{URL_HOST}</span><span class="path">{URL_PATH}</span></span><span class="btn star">{icon('star')}</span></div>
<span class="btn dlb">{icon('dl')}</span><span class="btn">{icon('menu')}</span></div>
<div class="content">{PAGE}</div>
<div class="bar"><div class="chip">{icon('file', style='color:#9A5B14')}<div><div>รายงานประจำปี-2569.pdf</div></div><span class="sub">1.5 / 2.4 MB</span><span class="prog"><i></i></span></div>
<div class="chip">{icon('file', style='color:#9A5B14')}<span>photos-amphawa.zip</span><span class="sub">เสร็จแล้ว · Done</span></div>
<span class="grow"></span><span class="link">แสดงทั้งหมด · Show all</span><span class="btn">{icon('close', style='width:14px;height:14px')}</span></div>
</div>"""
    return page_html("1 · Refined", css, body)


# --------------------------------------------------------------------------------------------
# 2. Compact: one 40 px row for everything; the active tab is the address field.
# --------------------------------------------------------------------------------------------

def m2():
    css = """
.row { height: 40px; flex: none; background: #F3F4F6; display: flex; align-items: center; gap: 2px; padding: 0 6px; border-bottom: 1px solid #DDE0E4; }
.btn { width: 28px; height: 28px; border-radius: 6px; display: flex; align-items: center; justify-content: center; color: #3b3f45; }
.btn.off { color: #c0c4ca; }
.sep { width: 1px; height: 18px; background: #D3D7DC; margin: 0 6px; }
.t { height: 28px; display: flex; align-items: center; gap: 6px; padding: 0 8px; border-radius: 6px; font-size: 12px; color: #4d5157; width: 150px; flex: none; }
.t.pin { width: 30px; padding: 0 7px; }
.t.on { flex: 1; width: auto; background: #fff; border: 1px solid #C8CDD3; color: #1d1f22; font-size: 13.5px; padding: 0 4px 0 10px; }
.t.on .host { color: #1d1f22; } .t.on .path { color: #8b9097; }
.t.on .lock { color: #3f7d4e; }
.spin { width: 12px; height: 12px; border-radius: 6px; border: 2px solid #D6DAE0; border-top-color: #2F6FD6; flex: none; }
.cnt { font-size: 11px; color: #6b7078; padding: 0 6px; height: 20px; line-height: 20px; border: 1px solid #C8CDD3; border-radius: 5px; }
.content { flex: 1; min-height: 0; position: relative; }
.toast { position: absolute; right: 14px; bottom: 14px; width: 330px; background: #fff; border: 1px solid #C8CDD3; border-radius: 8px; padding: 10px 12px; font-size: 12.5px; }
.toast .row2 { display: flex; align-items: center; gap: 8px; height: 30px; }
.toast .sub { color: #7a7f86; font-size: 11.5px; }
.prog { height: 3px; background: #E3E6EA; border-radius: 2px; margin: 2px 0 4px 24px; }
.prog i { display: block; width: 62%; height: 100%; background: #2F6FD6; border-radius: 2px; }
.tag { position: absolute; right: 360px; bottom: 30px; background: #FFF7C2; color: #5a4a00; border: 1px dashed #B59B00; border-radius: 4px; font-size: 12px; padding: 4px 8px; }
"""
    tabs = []
    for letter, color, title, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="t pin">{fav(letter, color)}</div>')
        elif st == "active":
            tabs.append(f'<div class="t on">{fav(letter, color)}<span class="lock">{icon("lock", style="width:13px;height:13px")}</span><span class="grow ell"><span class="host">{URL_HOST}</span><span class="path">{URL_PATH}</span></span><span class="btn" style="color:#2F6FD6">{icon("star", style="width:15px;height:15px")}</span><span class="btn">{icon("close", style="width:13px;height:13px")}</span></div>')
        else:
            lead = '<span class="spin"></span>' if st == "loading" else fav(letter, color)
            tabs.append(f'<div class="t">{lead}<span class="grow ell">{title}</span></div>')
    body = f"""<div class="win">{oscap('คู่มือเที่ยวตลาดน้ำอัมพวา — ResinCore')}
<div class="row"><span class="btn">{icon('back')}</span><span class="btn off">{icon('fwd')}</span><span class="btn">{icon('reload')}</span><span class="sep"></span>
{''.join(tabs)}<span class="btn">{icon('plus')}</span><span class="sep"></span><span class="cnt">5</span><span class="btn">{icon('dl')}</span><span class="btn">{icon('menu')}</span></div>
<div class="content">{PAGE}
<div class="toast"><div class="row2">{icon('dl', style='color:#2F6FD6')}<span class="grow ell">รายงานประจำปี-2569.pdf</span><span class="sub">1.5 / 2.4 MB</span></div><div class="prog"><i></i></div>
<div class="row2">{icon('file', style='color:#3f7d4e')}<span class="grow ell">photos-amphawa.zip</span><span class="sub" style="color:#2F6FD6">เปิด · Open</span></div></div>
<div class="tag">หมายเหตุ: ไม่มีแถบล่าง ดาวน์โหลดเป็นป๊อปอัป → · note: no bottom bar</div>
</div></div>"""
    return page_html("2 · Compact", css, body)


# --------------------------------------------------------------------------------------------
# 3. Vertical tabs: a sidebar with pinned tiles and full-width tab rows.
# --------------------------------------------------------------------------------------------

def m3():
    css = """
.main { flex: 1; min-height: 0; display: flex; }
.side { width: 264px; flex: none; background: #EEF1F4; border-right: 1px solid #D9DEE3; display: flex; flex-direction: column; padding: 10px 8px; gap: 2px; font-size: 13px; }
.pins { display: grid; grid-template-columns: repeat(4, 1fr); gap: 6px; margin-bottom: 10px; }
.pins div { height: 40px; border-radius: 8px; background: #fff; border: 1px solid #D9DEE3; display: flex; align-items: center; justify-content: center; }
.pins .fav { width: 18px; height: 18px; line-height: 18px; }
.lbl { font-size: 11px; color: #727982; letter-spacing: .06em; padding: 6px 8px 4px; }
.tr { height: 34px; display: flex; align-items: center; gap: 10px; padding: 0 6px 0 10px; border-radius: 8px; color: #3a3f45; }
.tr.on { background: #fff; border: 1px solid #D0D6DC; color: #15181b; }
.tr .x { color: #8a9098; }
.grp { display: flex; align-items: center; gap: 8px; padding: 8px 8px 4px; font-size: 11.5px; color: #3C6E8F; }
.grp i { width: 8px; height: 8px; border-radius: 4px; background: #3C6E8F; }
.spin { width: 14px; height: 14px; border-radius: 7px; border: 2px solid #D3DAE1; border-top-color: #3C6E8F; flex: none; }
.newtab { margin-top: 4px; color: #5c636b; }
.dl { margin-top: auto; background: #fff; border: 1px solid #D9DEE3; border-radius: 8px; padding: 8px 10px; font-size: 12.5px; }
.dl .r { display: flex; align-items: center; gap: 8px; height: 22px; }
.dl .sub { color: #727982; font-size: 11.5px; }
.prog { height: 3px; background: #E2E6EA; border-radius: 2px; margin: 4px 0 6px; }
.prog i { display: block; width: 62%; height: 100%; background: #3C6E8F; border-radius: 2px; }
.right { flex: 1; min-width: 0; display: flex; flex-direction: column; }
.tb { height: 44px; flex: none; display: flex; align-items: center; gap: 4px; padding: 0 10px; background: #fff; border-bottom: 1px solid #E1E5E9; }
.btn { width: 30px; height: 30px; border-radius: 6px; display: flex; align-items: center; justify-content: center; color: #3a3f45; }
.btn.off { color: #c3c8ce; }
.addr { flex: 1; height: 32px; border-radius: 8px; background: #F1F3F5; display: flex; align-items: center; gap: 8px; padding: 0 6px 0 12px; font-size: 14px; margin: 0 6px; }
.addr .path { color: #8a9098; } .addr .lock { color: #3f7d4e; }
.content { flex: 1; min-height: 0; }
.upd { height: 38px; flex: none; display: flex; align-items: center; gap: 10px; padding: 0 14px; background: #E8F0F6; border-top: 1px solid #CADAE6; font-size: 13px; color: #24465c; }
.pb { height: 26px; padding: 0 12px; border-radius: 6px; background: #3C6E8F; color: #fff; display: flex; align-items: center; }
.pg2 { height: 26px; padding: 0 10px; display: flex; align-items: center; color: #24465c; }
"""
    pins = "".join(f"<div>{fav(l, c)}</div>" for l, c in [("M", "#2F6FD6"), ("P", "#C9782A"), ("G", "#24292f"), ("N", "#B03A48")])
    rows = []
    for letter, color, title, st in TABS[1:]:
        lead = '<span class="spin"></span>' if st == "loading" else fav(letter, color)
        on = " on" if st == "active" else ""
        x = f'<span class="x">{icon("close", style="width:13px;height:13px")}</span>' if st == "active" else ""
        rows.append(f'<div class="tr{on}">{lead}<span class="grow ell">{title}</span>{x}</div>')
    body = f"""<div class="win">{oscap('คู่มือเที่ยวตลาดน้ำอัมพวา — ResinCore')}
<div class="main"><div class="side">
<div class="pins">{pins}</div>
<div class="grp"><i></i>ทริปอัมพวา · 2 แท็บ</div>{rows[0]}{rows[2]}
<div class="lbl">แท็บอื่น · OTHER TABS</div>{rows[1]}{rows[3]}
<div class="tr" style="color:#3a3f45">{fav('K', '#8B6F3E')}<span class="grow ell">นิราศภูเขาทอง — สุนทรภู่ (ฉบับเต็ม)</span></div>
<div class="tr newtab">{icon('plus')}<span>แท็บใหม่ · New tab</span></div>
<div class="dl"><div class="r">{icon('dl', style='color:#3C6E8F')}<span class="grow ell">รายงานประจำปี-2569.pdf</span><span class="sub">62%</span></div><div class="prog"><i></i></div>
<div class="r">{icon('file', style='color:#3f7d4e')}<span class="grow ell">photos-amphawa.zip</span><span class="sub">เสร็จ</span></div></div>
</div>
<div class="right"><div class="tb"><span class="btn">{icon('side')}</span><span class="btn">{icon('back')}</span><span class="btn off">{icon('fwd')}</span><span class="btn">{icon('reload')}</span>
<div class="addr"><span class="lock">{icon('lock', style='width:14px;height:14px')}</span><span class="grow ell">{URL_HOST}<span class="path">{URL_PATH}</span></span><span class="btn" style="color:#3C6E8F">{icon('star')}</span></div><span class="btn">{icon('menu')}</span></div>
<div class="content">{PAGE}</div>
<div class="upd">{icon('up')}<span class="grow">ResinCore 0.4.0 พร้อมติดตั้งแล้ว — รีสตาร์ตเพื่ออัปเดต · Restart to update</span><span class="pb">รีสตาร์ต · Restart</span><span class="pg2">ภายหลัง</span></div>
</div></div></div>"""
    return page_html("3 · Vertical tabs", css, body)


# --------------------------------------------------------------------------------------------
# 4. Thai-first: Sarabun UI face, taller rows for stacked marks, Thai labels with English under.
# --------------------------------------------------------------------------------------------

def m4():
    css = """
body { font-family: 'Sarabun', 'Noto Sans', sans-serif; }
.strip { height: 48px; flex: none; background: #E9E4DC; display: flex; align-items: flex-end; padding-left: 10px; gap: 4px; }
.tab { height: 40px; width: 232px; display: flex; align-items: center; gap: 10px; padding: 0 10px 0 14px; font-size: 15px; color: #4b443b; border-radius: 10px 10px 0 0; line-height: 1.7; }
.tab.on { background: #FFFDF8; color: #231f1a; }
.tab.pin { width: 48px; justify-content: center; padding: 0; }
.spin { width: 15px; height: 15px; border-radius: 8px; border: 2px solid #E6D4BC; border-top-color: #B5651D; flex: none; }
.tab .x { color: #857c70; }
.newt { width: 34px; height: 34px; margin-bottom: 3px; display: flex; align-items: center; justify-content: center; color: #4b443b; }
.tb { height: 52px; flex: none; display: flex; align-items: center; gap: 6px; padding: 0 10px; background: #FFFDF8; border-bottom: 1px solid #E6DED2; }
.btn { width: 36px; height: 36px; border-radius: 8px; display: flex; align-items: center; justify-content: center; color: #3b352e; }
.btn svg { width: 18px; height: 18px; }
.btn.off { color: #c9c0b3; }
.addr { flex: 1; height: 38px; border-radius: 10px; background: #F3EEE6; border: 1px solid #E3D9CB; display: flex; align-items: center; gap: 10px; padding: 0 6px 0 14px; font-size: 16px; margin: 0 6px; font-family: 'Sarabun', 'Noto Sans', sans-serif; }
.addr .path { color: #8c8274; } .addr .lock { color: #4d7a35; }
.addr .note { font-size: 12px; color: #8c8274; border-left: 1px solid #E3D9CB; padding-left: 10px; }
.labbtn { display: flex; flex-direction: column; align-items: center; justify-content: center; height: 44px; padding: 0 8px; color: #3b352e; font-size: 12.5px; line-height: 1.25; }
.labbtn small { font-size: 10px; color: #8c8274; font-family: 'Noto Sans'; }
.content { flex: 1; min-height: 0; }
.content .pg, .content .pg p { font-family: 'Sarabun', 'Noto Sans', sans-serif; }
.content .pg p { font-size: 17px; line-height: 1.8; }
.content .pg .en { font-family: 'Noto Sans'; font-size: 14px; }
.content .pg .hero h1 { font-size: 32px; line-height: 1.55; }
.bar { height: 52px; flex: none; display: flex; align-items: center; gap: 14px; padding: 0 16px; background: #F6F1E9; border-top: 1px solid #E6DED2; font-size: 15px; }
.two { display: flex; flex-direction: column; line-height: 1.35; }
.two small { font-family: 'Noto Sans'; font-size: 11px; color: #8c8274; }
.pb { height: 34px; padding: 0 16px; border-radius: 8px; background: #B5651D; color: #fff; display: flex; align-items: center; font-size: 15px; }
.ghost { height: 34px; padding: 0 14px; border-radius: 8px; border: 1px solid #D9CDBC; display: flex; align-items: center; font-size: 15px; color: #4b443b; }
.status { position: absolute; left: 0; bottom: 52px; background: #FFFDF8; border: 1px solid #E6DED2; border-left: 0; border-bottom: 0; border-radius: 0 8px 0 0; padding: 3px 12px; font-size: 13px; color: #5b5247; }
"""
    titles = {
        "คู่มือเที่ยวตลาดน้ำอัมพวา": "คู่มือเที่ยวตลาดน้ำอัมพวา",
    }
    tabs = []
    for letter, color, title, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="tab pin">{fav(letter, color)}</div>')
            continue
        t = titles.get(title, title)
        if st == "":
            t = {"std::vec::Vec — Rust": "ปุ่มกดญี่ปุ่น — คีย์บอร์ด", "ประวัติ — resincore://history": "ประวัติการเข้าชม"}.get(title, title)
        lead = '<span class="spin"></span>' if st == "loading" else fav(letter, color)
        tabs.append(f'<div class="tab{" on" if st == "active" else ""}">{lead}<span class="grow ell">{t}</span><span class="x">{icon("close", style="width:15px;height:15px")}</span></div>')
    body = f"""<div class="win">{oscap('คู่มือเที่ยวตลาดน้ำอัมพวา — ResinCore')}
<div class="strip">{''.join(tabs)}<div class="newt">{icon('plus')}</div></div>
<div class="tb"><span class="btn">{icon('back')}</span><span class="btn off">{icon('fwd')}</span><span class="btn">{icon('reload')}</span>
<div class="addr"><span class="lock">{icon('lock', style='width:15px;height:15px')}</span><span class="grow ell">https://เที่ยวไทย.ตัวอย่าง.ไทย<span class="path">/อัมพวา/ตลาดน้ำ</span></span><span class="note">ปลอดภัย</span><span class="btn" style="color:#B5651D">{icon('star')}</span></div>
<span class="labbtn">{icon('book', style='width:18px;height:18px')}บุ๊กมาร์ก<small>Bookmarks</small></span>
<span class="labbtn">{icon('dl', style='width:18px;height:18px')}ดาวน์โหลด<small>Downloads</small></span>
<span class="btn">{icon('menu')}</span></div>
<div class="content" style="position:relative">{PAGE}</div>
<div class="status">กำลังโหลด สูตรต้มยำกุ้งน้ำข้น… ๗๐%</div>
<div class="bar">{icon('up', style='width:20px;height:20px;color:#B5651D')}
<div class="two grow"><span>มีรุ่นใหม่ ๐.๔.๐ พร้อมติดตั้ง — ปิดแล้วเปิดใหม่เพื่ออัปเดต</span><small>ResinCore 0.4.0 is ready · restart to update · 7 ธ.ค. 2569</small></div>
<span class="pb">เริ่มใหม่เดี๋ยวนี้</span><span class="ghost">ไว้ทีหลัง</span></div>
</div>"""
    return page_html("4 · Thai-first", css, body)


# --------------------------------------------------------------------------------------------
# 5. Dark command bar: dark chrome, the address field opens a command panel over the page.
# --------------------------------------------------------------------------------------------

def m5():
    css = """
.win { background: #17191D; color: #E6E8EB; }
.strip { height: 40px; flex: none; display: flex; align-items: center; padding-left: 8px; gap: 4px; }
.tab { height: 30px; width: 200px; display: flex; align-items: center; gap: 8px; padding: 0 8px 0 10px; font-size: 12.5px; color: #A9AEB5; border-radius: 7px; }
.tab.on { background: #2A2E35; color: #F2F3F5; }
.tab.pin { width: 34px; padding: 0 9px; }
.spin { width: 13px; height: 13px; border-radius: 7px; border: 2px solid #3A3F47; border-top-color: #E9A23B; flex: none; }
.caps { margin-left: auto; align-self: flex-start; display: flex; }
.caps span { width: 46px; height: 32px; display: flex; align-items: center; justify-content: center; color: #C9CDD2; }
.caps svg { width: 10px; height: 10px; stroke-width: 1; }
.tb { height: 42px; flex: none; display: flex; align-items: center; gap: 4px; padding: 0 8px 6px; }
.btn { width: 30px; height: 30px; border-radius: 6px; display: flex; align-items: center; justify-content: center; color: #C9CDD2; }
.btn.off { color: #5A6068; }
.cmd { width: 640px; margin: 0 auto; height: 32px; border-radius: 8px; background: #23272D; border: 1px solid #E9A23B; display: flex; align-items: center; gap: 8px; padding: 0 10px; font-size: 13.5px; }
.cmd .caret { width: 1px; height: 16px; background: #E9A23B; }
.cmd .hint { margin-left: auto; color: #7C828A; font-size: 11.5px; }
.content { flex: 1; min-height: 0; position: relative; border-top: 1px solid #2A2E35; }
.scrim { position: absolute; inset: 0; background: rgba(10,11,13,.55); }
.panel { position: absolute; top: 6px; left: 50%; margin-left: -320px; width: 640px; background: #1F2227; border: 1px solid #343941; border-radius: 10px; padding: 6px; font-size: 13.5px; }
.sec { font-size: 11px; letter-spacing: .08em; color: #7C828A; padding: 8px 10px 4px; }
.it { height: 36px; display: flex; align-items: center; gap: 10px; padding: 0 10px; border-radius: 7px; color: #D9DCE0; }
.it.sel { background: #3A2E1B; color: #fff; }
.it .u { color: #7C828A; font-size: 12px; }
.it .k { margin-left: auto; color: #7C828A; font-size: 11px; border: 1px solid #3A3F47; border-radius: 4px; padding: 0 6px; }
.it svg { color: #A9AEB5; }
.it.sel svg { color: #E9A23B; }
.bar { height: 38px; flex: none; display: flex; align-items: center; gap: 10px; padding: 0 12px; background: #1E2126; border-top: 1px solid #2A2E35; font-size: 12.5px; color: #C9CDD2; }
.chip { display: flex; align-items: center; gap: 8px; height: 28px; padding: 0 10px; border-radius: 6px; background: #2A2E35; }
.chip .sub { color: #7C828A; }
.prog { width: 80px; height: 3px; background: #3A3F47; border-radius: 2px; }
.prog i { display: block; width: 62%; height: 100%; background: #E9A23B; border-radius: 2px; }
"""
    tabs = []
    for letter, color, title, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="tab pin">{fav(letter, color)}</div>')
            continue
        lead = '<span class="spin"></span>' if st == "loading" else fav(letter, color)
        tabs.append(f'<div class="tab{" on" if st == "active" else ""}">{lead}<span class="grow ell">{title}</span></div>')
    items = [
        ("sel", "search", "ต้มยำกุ้ง<span style='color:#E9A23B'>น้ำข้น</span>", "ค้นหา · Search", "Enter"),
        ("", "hist", "สูตรต้มยำกุ้งน้ำข้น ก็ได้ไม่ยาก", "recipes.example/tomyum", ""),
        ("", "book", "ต้มยำกุ้ง — วิกิตำรา", "th.wikibooks.example/ต้มยำ", ""),
    ]
    acts = [
        ("", "hist", "เปิดประวัติ · Open history", "resincore://history", "Ctrl H"),
        ("", "dl", "ดาวน์โหลด · Downloads", "resincore://downloads", "Ctrl J"),
        ("", "shield", "ล้างข้อมูลการท่องเว็บ · Clear browsing data", "", ""),
    ]

    def row(it):
        cls, ic, a, b, k = it
        kk = f'<span class="k">{k}</span>' if k else ""
        return f'<div class="it {cls}">{icon(ic)}<span>{a}</span><span class="u">{b}</span>{kk}</div>'

    body = f"""<div class="win">
<div class="strip">{''.join(tabs)}<span class="btn">{icon('plus')}</span>
<div class="caps"><span>{icon('min')}</span><span>{icon('max')}</span><span>{icon('x')}</span></div></div>
<div class="tb"><span class="btn">{icon('back')}</span><span class="btn off">{icon('fwd')}</span><span class="btn">{icon('reload')}</span>
<div class="cmd">{icon('search', style='color:#E9A23B')}<span>ต้มยำกุ้ง</span><span class="caret"></span><span class="hint">พิมพ์ที่อยู่ ค้นหา หรือคำสั่ง · Ctrl L</span></div>
<span class="btn">{icon('dl')}</span><span class="btn">{icon('menu')}</span></div>
<div class="content">{PAGE}<div class="scrim"></div>
<div class="panel"><div class="sec">ผลลัพธ์ · RESULTS</div>{''.join(row(i) for i in items)}
<div class="sec">คำสั่ง · COMMANDS</div>{''.join(row(i) for i in acts)}</div></div>
<div class="bar"><div class="chip">{icon('dl', style='color:#E9A23B')}<span>รายงานประจำปี-2569.pdf</span><span class="sub">1.5 / 2.4 MB</span><span class="prog"><i></i></span></div>
<div class="chip">{icon('file')}<span>photos-amphawa.zip</span><span class="sub">เสร็จแล้ว</span></div><span class="grow"></span><span class="btn">{icon('close', style='width:14px;height:14px')}</span></div>
</div>"""
    return page_html("5 · Dark command bar", css, body)


MOCKUPS = [
    ("1-refined", m1), ("2-compact", m2), ("3-vertical-tabs", m3), ("4-thai-first", m4), ("5-dark-command", m5),
]


def write_html():
    for name, fn in MOCKUPS:
        (HERE / f"{name}.html").write_text(fn(), encoding="utf-8")


def find_browser():
    for p in [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        shutil.which("chromium"), shutil.which("google-chrome"),
    ]:
        if p and os.path.exists(p):
            return p
    sys.exit("no Chrome/Edge found for --png")


def render_png():
    # Serve the repo over HTTP so @font-face can load the vendored fonts (file:// cannot).
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *a):
            pass

    handler = functools.partial(Quiet, directory=str(ROOT))
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    port = srv.server_address[1]
    browser = find_browser()
    prof = HERE / ".chrome-profile"
    try:
        for name, _ in MOCKUPS:
            url = f"http://127.0.0.1:{port}/docs/design/ui-rework/{name}.html"
            out = HERE / f"{name}.png"
            subprocess.run([browser, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                            f"--user-data-dir={prof}", "--force-device-scale-factor=1",
                            f"--window-size={W},{H}", "--virtual-time-budget=3000",
                            f"--screenshot={out}", url], check=True, capture_output=True)
            print("wrote", out.name)
    finally:
        srv.shutdown()
        shutil.rmtree(prof, ignore_errors=True)


if __name__ == "__main__":
    write_html()
    if "--png" in sys.argv:
        render_png()
