"""Builds the five browser-chrome mockups (HTML) and renders them to PNG.

    python docs/design/ui-rework/build.py          # write the HTML files
    python docs/design/ui-rework/build.py --png    # and render PNGs with headless Chrome/Edge

index.html is written from index.src.html with every picture embedded, so it shows its images
anywhere (preview panes that block relative files included).

Rules the mockups keep, so every one of them can be drawn by our own rasterizer:
- fonts: only the vendored faces in crates/resincore-text/data/fonts (Noto Sans, Noto Sans Thai,
  Sarabun; Regular only, bold is synthetic as in the engine);
- flat fills, 1 px / 2 px borders, straight alpha, rounded shapes (anti-aliased `fill_path`);
- no box-shadow, no gradient, no blur.
Windows 11 conventions: caption buttons on the right (46 px wide), app icon and title on the left,
4 px control radius, 8 px flyout radius, accent underline on the focused text field.
"""

import base64
import functools
import http.server
import re
import os
import pathlib
import shutil
import subprocess
import sys
import threading

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
W, H = 1440, 900

FONTS = """
@font-face { font-family: 'Noto Sans'; src: url('../../../crates/resincore-text/data/fonts/NotoSans-Regular.ttf'); }
@font-face { font-family: 'Noto Sans Thai'; src: url('../../../crates/resincore-text/data/fonts/NotoSansThai-Regular.ttf'); }
@font-face { font-family: 'Sarabun'; src: url('../../../crates/resincore-text/data/fonts/Sarabun-Regular.ttf'); }
"""

BASE_CSS = FONTS + f"""
* {{ box-sizing: border-box; margin: 0; padding: 0; }}
html, body {{ width: {W}px; height: {H}px; overflow: hidden; }}
body {{ font-family: 'Noto Sans', 'Noto Sans Thai', sans-serif; font-size: 13px; color: #1b1b1b;
       -webkit-font-smoothing: antialiased; }}
.win {{ position: relative; width: {W}px; height: {H}px; display: flex; flex-direction: column; overflow: hidden; }}
svg.i {{ width: 16px; height: 16px; flex: none; fill: none; stroke: currentColor; stroke-width: 1.5;
        stroke-linecap: round; stroke-linejoin: round; }}
.fav {{ width: 16px; height: 16px; border-radius: 4px; flex: none; color: #fff; font-size: 10px;
       line-height: 16px; text-align: center; }}
.ell {{ white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
.grow {{ flex: 1; min-width: 0; }}
.caps {{ display: flex; align-self: flex-start; flex: none; }}
.caps span {{ width: 46px; display: flex; align-items: center; justify-content: center; }}
.caps svg {{ width: 10px; height: 10px; fill: none; stroke: currentColor; stroke-width: 1; stroke-linecap: square; stroke-linejoin: miter; }}
.btn {{ display: flex; align-items: center; justify-content: center; flex: none; }}
"""

ICONS = {
    "back": '<path d="M19 12H5.5M11 6l-6 6 6 6"/>',
    "fwd": '<path d="M5 12h13.5M13 6l6 6-6 6"/>',
    "reload": '<path d="M18.5 12a6.5 6.5 0 1 1-1.9-4.6"/><path d="M18.5 4.5v4h-4"/>',
    "close": '<path d="M7 7l10 10M17 7L7 17"/>',
    "plus": '<path d="M12 5v14M5 12h14"/>',
    "star": '<path d="M12 4.5l2.3 4.7 5.2.8-3.8 3.6.9 5.1-4.6-2.4-4.6 2.4.9-5.1-3.8-3.6 5.2-.8z"/>',
    "starf": '<path fill="currentColor" d="M12 4.5l2.3 4.7 5.2.8-3.8 3.6.9 5.1-4.6-2.4-4.6 2.4.9-5.1-3.8-3.6 5.2-.8z"/>',
    "lock": '<rect x="6.5" y="10.5" width="11" height="9" rx="2"/><path d="M9 10.5V8a3 3 0 0 1 6 0v2.5"/>',
    "dl": '<path d="M12 4.5v10M7.5 10.5l4.5 4.5 4.5-4.5M5.5 19.5h13"/>',
    "menu": '<circle cx="5.5" cy="12" r=".9"/><circle cx="12" cy="12" r=".9"/><circle cx="18.5" cy="12" r=".9"/>',
    "search": '<circle cx="11" cy="11" r="6"/><path d="M20 20l-4.6-4.6"/>',
    "side": '<rect x="4" y="5" width="16" height="14" rx="2.5"/><path d="M9.5 5v14"/>',
    "hist": '<path d="M4.5 12a7.5 7.5 0 1 0 2.2-5.3"/><path d="M4.5 5v4h4M12 8.5V12l2.5 2"/>',
    "book": '<path d="M7 4.5h10v15l-5-3.5-5 3.5z"/>',
    "shield": '<path d="M12 4l6.5 2.5v5c0 4-2.8 6.8-6.5 8-3.7-1.2-6.5-4-6.5-8v-5z"/>',
    "min": '<path d="M0 5.5h10"/>',
    "max": '<rect x="0.5" y="0.5" width="9" height="9" rx="1"/>',
    "x": '<path d="M0.5 0.5l9 9M9.5 0.5l-9 9"/>',
    "file": '<path d="M7 3.5h6.5l4 4v13H7z"/><path d="M13.5 3.5v4h4"/>',
    "folder": '<path d="M3.5 7h6l2 2h9v10h-17z"/>',
    "up": '<path d="M12 19.5V6.5M6.5 12l5.5-5.5 5.5 5.5"/>',
    "info": '<circle cx="12" cy="12" r="8"/><path d="M12 11v5M12 8h.01"/>',
    "tab": '<rect x="3.5" y="5.5" width="17" height="13" rx="2"/><path d="M3.5 9.5h17"/>',
    "chev": '<path d="M9 6l6 6-6 6"/>',
    "chevd": '<path d="M6 9l6 6 6-6"/>',
    "check": '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
    "key": '<circle cx="8.5" cy="12" r="3.5"/><path d="M12 12h8M17 12v3"/>',
    "grid": '<rect x="4.5" y="4.5" width="6" height="6" rx="1.5"/><rect x="13.5" y="4.5" width="6" height="6" rx="1.5"/><rect x="4.5" y="13.5" width="6" height="6" rx="1.5"/><rect x="13.5" y="13.5" width="6" height="6" rx="1.5"/>',
    "gear": '<circle cx="12" cy="12" r="3"/><path d="M12 3.5v3M12 17.5v3M3.5 12h3M17.5 12h3M6 6l2.1 2.1M15.9 15.9L18 18M6 18l2.1-2.1M15.9 8.1L18 6"/>',
    "app": '<path fill="currentColor" d="M12 3c3.4 3.6 5.2 6.6 5.2 9.3a5.2 5.2 0 0 1-10.4 0C6.8 9.6 8.6 6.6 12 3z"/>',
}


def icon(name, style="", cls="i"):
    st = f' style="{style}"' if style else ""
    return f'<svg class="{cls}" viewBox="0 0 24 24"{st}>{ICONS[name]}</svg>'


def caps_svg(name):
    return f'<svg viewBox="0 0 10 10">{ICONS[name]}</svg>'


def caps(height, color):
    return (f'<div class="caps" style="color:{color}">' +
            "".join(f'<span style="height:{height}px">{caps_svg(n)}</span>' for n in ("min", "max", "x")) +
            "</div>")


def fav(letter, color, size=16):
    return (f'<span class="fav" style="background:{color};width:{size}px;height:{size}px;'
            f'line-height:{size}px;font-size:{round(size * .62)}px">{letter}</span>')


# The tabs every mockup shows: (letter, colour, Thai/English title, host, state).
TABS = [
    ("M", "#2D6BCF", "Mail — กล่องจดหมาย", "mail.example", "pinned"),
    ("C", "#17775E", "ปฏิทิน · Calendar", "calendar.example", "pinned"),
    ("T", "#A65A0B", "คู่มือเที่ยวตลาดน้ำอัมพวา", "travel.example", "active"),
    ("R", "#3F5FA8", "จองตั๋วรถไฟ กรุงเทพฯ–หัวหิน", "rail.example", ""),
    ("S", "#2E7D4F", "สูตรต้มยำกุ้งน้ำข้น ก็ได้ไม่ยาก", "recipes.example", "loading"),
    ("V", "#6A4C93", "Vec in std::vec — Rust", "docs.example", ""),
    ("H", "#5F6368", "ประวัติ · History", "resincore://history", ""),
]
HOST = "travel.example"
PATH = "/th/samut-songkhram/amphawa"

# The same page under every chrome, so only the chrome differs.
PAGE_CSS = """
.pg { background: #fff; color: #1f2328; height: 100%; overflow: hidden; }
.pg .crumb { font-size: 12.5px; color: #5b636d; padding: 14px 48px 0; display: flex; gap: 8px; align-items: center; }
.pg .crumb svg { width: 12px; height: 12px; color: #9aa1a9; }
.pg .hero { display: flex; gap: 40px; padding: 18px 48px 26px; align-items: flex-end; }
.pg h1 { font-weight: normal; font-size: 34px; line-height: 1.45; color: #14302c; max-width: 980px; }
.pg .meta { font-size: 13px; color: #5b636d; margin-top: 6px; }
.pg .photo { height: 230px; margin: 0 48px; border-radius: 8px; background: #2C6E63; position: relative; overflow: hidden; }
.pg .photo i { position: absolute; display: block; }
.pg .body { display: flex; gap: 48px; padding: 26px 48px; }
.pg .col { flex: 1; min-width: 0; max-width: 760px; }
.pg p { font-size: 16px; line-height: 1.8; margin-bottom: 14px; }
.pg .en { color: #4f5862; font-size: 14.5px; line-height: 1.7; }
.pg .aside { width: 300px; flex: none; font-size: 14px; line-height: 2; color: #2b3238; }
.pg .aside b { font-weight: normal; color: #5b636d; font-size: 12.5px; display: block; margin-bottom: 2px; }
"""

PHOTO = ('<div class="photo">'
         '<i style="left:0;right:0;bottom:0;height:86px;background:#1F5049"></i>'
         '<i style="left:0;right:0;bottom:60px;height:10px;background:#3E8A7C"></i>'
         '<i style="left:90px;bottom:70px;width:220px;height:70px;background:#D9A441;border-radius:4px 4px 0 0"></i>'
         '<i style="left:120px;bottom:140px;width:160px;height:34px;background:#8C3B22;border-radius:40px 40px 0 0"></i>'
         '<i style="left:380px;bottom:70px;width:180px;height:56px;background:#E8D2A6;border-radius:4px 4px 0 0"></i>'
         '<i style="left:640px;bottom:24px;width:180px;height:22px;background:#8C3B22;border-radius:0 0 90px 90px"></i>'
         '<i style="right:120px;top:34px;width:64px;height:64px;background:#F2C14E;border-radius:32px"></i>'
         '</div>')

PAGE = f"""<div class="pg">
<div class="crumb">หน้าแรก {icon('chev')} เที่ยวภาคกลาง {icon('chev')} สมุทรสงคราม</div>
<div class="hero"><div><h1>ตลาดน้ำอัมพวา: เที่ยวเย็นวันศุกร์ ชิมก๋วยเตี๋ยวเรือ ล่องเรือดูหิ่งห้อย</h1>
<div class="meta">อ่าน ๖ นาที · ปรับปรุง ๗ ธ.ค. ๒๕๖๙ · Amphawa floating market guide</div></div></div>
{PHOTO}
<div class="body"><div class="col">
<p>ตลาดน้ำอัมพวาเปิดเฉพาะวันศุกร์ถึงอาทิตย์ ช่วงบ่ายสามโมงถึงสองทุ่ม นั่งเรือชมหิ่งห้อยได้หลังพระอาทิตย์ตก ค่าเรือประมาณคนละ ๖๐ บาท ควรไปถึงก่อนห้าโมงเย็นเพื่อหาที่จอดรถ</p>
<p class="en">Amphawa floating market opens Friday to Sunday afternoons. Firefly boat tours leave after sunset; arrive before 5 pm to find parking.</p>
</div><div class="aside"><b>ในหน้านี้ · On this page</b>การเดินทาง · Getting there<br>ร้านอร่อย ๑๒ ร้าน<br>ล่องเรือชมหิ่งห้อย<br>ที่พักริมน้ำ · Homestays</div></div></div>"""


def page_html(title, css, body):
    return f"""<!DOCTYPE html>
<html lang="th"><head><meta charset="utf-8"><title>{title}</title>
<style>{BASE_CSS}{PAGE_CSS}{css}</style></head>
<body>{body}</body></html>
"""


def spin(track, head, size=14):
    return (f'<span style="width:{size}px;height:{size}px;border-radius:50%;flex:none;'
            f'border:2px solid {track};border-top-color:{head};border-right-color:{head}"></span>')


# --------------------------------------------------------------------------------------------
# 1. Resin: an amber title bar like Office's coloured caption; loading pours into the tab.
# --------------------------------------------------------------------------------------------

def m1():
    css = """
.cap { height: 44px; flex: none; background: #9A560C; display: flex; align-items: flex-end; padding-left: 10px; color: #FCEBD2; }
.cap .caps span { color: #FCEBD2; }
.appi { width: 34px; height: 38px; display: flex; align-items: center; justify-content: center; align-self: flex-start; margin-top: 3px; color: #FFD58A; }
.tab { position: relative; height: 36px; width: 232px; display: flex; align-items: center; gap: 9px; padding: 0 8px 0 12px;
       font-size: 12.5px; color: #FCEBD2; border-radius: 8px 8px 0 0; overflow: hidden; }
.tab .t { position: relative; }
.tab .ld { position: relative; display: flex; }
.tab + .tab::after { content: ''; position: absolute; left: 0; top: 11px; height: 14px; width: 1px; background: rgba(255,235,205,.28); }
.tab.on::after, .tab.on + .tab::after { display: none; }
.tab.pin { width: 42px; justify-content: center; padding: 0; }
.tab.on { background: #FFFAF3; color: #2B1C0E; }
.tab .pour { position: absolute; left: 0; top: 0; bottom: 0; width: 64%; background: rgba(255,214,150,.26); }
.tab .x { color: rgba(252,235,210,.75); position: relative; }
.tab.on .x { color: #6E5A44; }
.newt { width: 32px; height: 32px; margin: 0 0 2px 4px; display: flex; align-items: center; justify-content: center; color: #FCEBD2; border-radius: 6px; }
.tb { height: 48px; flex: none; background: #FFFAF3; display: flex; align-items: center; gap: 2px; padding: 0 8px; border-bottom: 1px solid #EADBC6; }
.b { width: 36px; height: 36px; border-radius: 6px; color: #3B2A18; }
.b.off { color: #CDBCA6; }
.addr { flex: 1; height: 36px; margin: 0 8px; border-radius: 6px; background: #fff; border: 1px solid #E4D3BC;
        display: flex; align-items: center; gap: 10px; padding: 0 4px 0 12px; font-size: 14px; position: relative; }
.addr .site { display: flex; align-items: center; gap: 6px; height: 26px; padding: 0 9px; border-radius: 4px; background: #F5ECDF; color: #4A3A26; font-size: 12.5px; }
.addr .host { color: #1E140A; } .addr .path { color: #75614B; }
.content { flex: 1; min-height: 0; }
.bar { height: 48px; flex: none; background: #FBF3E7; border-top: 1px solid #EADBC6; display: flex; align-items: center; gap: 10px; padding: 0 10px 0 14px; font-size: 13px; color: #2B1C0E; }
.chip { position: relative; display: flex; align-items: center; gap: 10px; height: 34px; padding: 0 14px 0 10px; border-radius: 6px; background: #fff; border: 1px solid #E4D3BC; overflow: hidden; }
.chip > * { position: relative; }
.chip .pour { position: absolute; left: 0; top: 0; bottom: 0; width: 62%; background: rgba(214,140,30,.16); }
.chip .sub { color: #7A6650; font-size: 12px; }
.chip.lit { border-color: #B4680F; background: #FFF4E2; }
.chip.lit .dot { width: 8px; height: 8px; border-radius: 4px; background: #B4680F; }
.lnk { color: #8A4A06; padding: 0 10px; height: 32px; display: flex; align-items: center; border-radius: 6px; }
"""
    tabs = []
    for letter, color, title, host, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="tab pin">{fav(letter, color)}</div>')
            continue
        pour = '<span class="pour"></span>' if st == "loading" else ""
        lead = spin("rgba(255,230,190,.35)", "#FFD58A") if st == "loading" else fav(letter, color)
        on = " on" if st == "active" else ""
        tabs.append(f'<div class="tab{on}">{pour}<span class="ld">{lead}</span><span class="grow ell t">{title}</span>'
                    f'<span class="x">{icon("close", "width:14px;height:14px")}</span></div>')
    body = f"""<div class="win">
<div class="cap"><span class="appi">{icon('app', 'width:18px;height:18px;stroke-width:1.6')}</span>{''.join(tabs[:6])}<div class="newt">{icon('plus')}</div><span class="grow"></span>{caps(36, '#FCEBD2')}</div>
<div class="tb"><span class="btn b">{icon('back', 'width:18px;height:18px')}</span><span class="btn b off">{icon('fwd', 'width:18px;height:18px')}</span><span class="btn b">{icon('reload', 'width:18px;height:18px')}</span>
<div class="addr"><span class="site">{icon('lock', 'width:14px;height:14px;color:#3D7A3A')}ปลอดภัย</span><span class="grow ell"><span class="host">{HOST}</span><span class="path">{PATH}</span></span><span class="btn b" style="color:#B4680F">{icon('starf', 'width:18px;height:18px')}</span></div>
<span class="btn b">{icon('dl', 'width:18px;height:18px')}</span><span class="btn b">{icon('menu', 'width:18px;height:18px')}</span></div>
<div class="content">{PAGE}</div>
<div class="bar"><div class="chip"><span class="pour"></span>{icon('file', 'color:#8A4A06')}<span>รายงานประจำปี-2569.pdf</span><span class="sub">1.5 / 2.4 MB · เหลือ ๓ วินาที</span></div>
<div class="chip lit"><span class="dot"></span><span>photos-amphawa.zip</span><span class="sub" style="color:#8A4A06">เสร็จแล้ว · เปิด</span></div>
<span class="grow"></span><span class="lnk">ดาวน์โหลดทั้งหมด · All downloads</span><span class="btn b">{icon('close', 'width:15px;height:15px')}</span></div>
</div>"""
    return page_html("1 · Resin", css, body)


# --------------------------------------------------------------------------------------------
# 2. Transit: vertical tabs drawn as a skytrain line; Thai above English like station signs.
# --------------------------------------------------------------------------------------------

def m2():
    css = """
.cap { height: 36px; flex: none; display: flex; align-items: center; background: #F4F6F7; padding-left: 14px; gap: 10px; font-size: 12px; color: #2A3238; }
.cap .caps span { color: #2A3238; }
.main { flex: 1; min-height: 0; display: flex; background: #F4F6F7; }
.side { width: 288px; flex: none; display: flex; flex-direction: column; padding: 4px 10px 10px; }
.pins { display: flex; gap: 6px; margin-bottom: 12px; }
.pins div { flex: 1; height: 40px; border-radius: 6px; background: #fff; border: 1px solid #E1E5E8; display: flex; align-items: center; justify-content: center; }
.line { position: relative; padding-left: 26px; margin-bottom: 8px; }
.line .rail { position: absolute; left: 11px; top: 30px; bottom: 16px; width: 4px; border-radius: 2px; }
.lh { display: flex; align-items: center; gap: 8px; height: 26px; margin-left: -26px; font-size: 12px; }
.lh .pill { height: 22px; padding: 0 10px; border-radius: 11px; color: #fff; display: flex; align-items: center; }
.lh .n { color: #5B6670; }
.st { position: relative; display: flex; align-items: center; gap: 10px; height: 46px; padding: 0 8px 0 10px; border-radius: 6px; }
.st .dot { position: absolute; left: -21px; top: 17px; width: 12px; height: 12px; border-radius: 6px; background: #fff; border: 3px solid; }
.st .tt { display: flex; flex-direction: column; min-width: 0; flex: 1; line-height: 1.35; }
.st .th { font-size: 13.5px; color: #1A2228; }
.st .en { font-size: 11px; color: #5B6670; }
.st.on { background: #fff; border: 1px solid #D6DCE0; }
.st.on .dot { width: 14px; height: 14px; left: -22px; top: 15px; border-radius: 7px; }
.st .x { color: #5F6A72; }
.newt { display: flex; align-items: center; gap: 10px; height: 36px; padding-left: 36px; color: #3F4A52; font-size: 13px; }
.dl { margin-top: auto; background: #fff; border: 1px solid #E1E5E8; border-radius: 8px; padding: 10px 12px 12px; font-size: 12.5px; }
.dl .hd { color: #5B6670; font-size: 12px; margin-bottom: 6px; }
.dl .r { display: flex; align-items: center; gap: 8px; height: 24px; }
.trk { position: relative; height: 4px; border-radius: 2px; background: #E3E8EB; margin: 6px 0 8px; }
.trk i { position: absolute; left: 0; top: 0; bottom: 0; width: 62%; border-radius: 2px; background: #1F7A35; }
.trk b { position: absolute; left: calc(62% - 5px); top: -3px; width: 10px; height: 10px; border-radius: 5px; background: #fff; border: 2px solid #1F7A35; }
.right { flex: 1; min-width: 0; display: flex; flex-direction: column; background: #fff; border-top-left-radius: 8px; border: 1px solid #E1E5E8; border-right: 0; border-bottom: 0; overflow: hidden; }
.tb { height: 48px; flex: none; display: flex; align-items: center; gap: 2px; padding: 0 8px; border-bottom: 1px solid #EBEEF0; }
.b { width: 36px; height: 36px; border-radius: 6px; color: #2A3238; }
.b.off { color: #C3CACF; }
.addr { flex: 1; height: 36px; margin: 0 8px; border-radius: 18px; background: #F1F3F4; display: flex; align-items: center; gap: 10px; padding: 0 6px 0 14px; font-size: 14px; }
.addr .path { color: #5F6A72; }
.content { flex: 1; min-height: 0; }
.upd { height: 56px; flex: none; display: flex; align-items: center; gap: 14px; padding: 0 16px; background: #10305A; color: #fff; }
.upd .tt { display: flex; flex-direction: column; line-height: 1.3; flex: 1; }
.upd .th { font-size: 14px; } .upd .en { font-size: 12px; color: #B8C8DE; }
.upd .ic { width: 30px; height: 30px; border-radius: 15px; background: #1F7A35; display: flex; align-items: center; justify-content: center; }
.pb { height: 34px; padding: 0 16px; border-radius: 6px; background: #fff; color: #10305A; display: flex; align-items: center; font-size: 13px; }
.gb { height: 34px; padding: 0 12px; display: flex; align-items: center; color: #D5E0EE; font-size: 13px; }
"""

    def station(i, color):
        letter, fc, title, host, st = TABS[i]
        lead = spin("#DDE3E6", color) if st == "loading" else fav(letter, fc)
        on = " on" if st == "active" else ""
        fill = f"background:{color};" if st == "active" else ""
        x = f'<span class="x">{icon("close", "width:14px;height:14px")}</span>' if st == "active" else ""
        return (f'<div class="st{on}"><span class="dot" style="border-color:{color};{fill}"></span>{lead}'
                f'<span class="tt"><span class="th ell">{title}</span><span class="en ell">{host}</span></span>{x}</div>')

    pins = "".join(f"<div>{fav(l, c, 18)}</div>" for l, c, *_ in TABS[:2]) + \
        "".join(f"<div>{fav(l, c, 18)}</div>" for l, c in [("B", "#B3261E"), ("N", "#24292F")])
    body = f"""<div class="win">
<div class="cap">{icon('app', 'width:16px;height:16px;color:#1F7A35')}<span>ResinCore</span><span class="grow"></span>{caps(36, '#2A3238')}</div>
<div class="main"><div class="side">
<div class="pins">{pins}</div>
<div class="line"><span class="rail" style="background:#1F7A35"></span><div class="lh"><span class="pill" style="background:#1F7A35">ทริปอัมพวา</span><span class="n">2 แท็บ · Trip</span></div>{station(2, '#1F7A35')}{station(4, '#1F7A35')}</div>
<div class="line"><span class="rail" style="background:#1F5FAE"></span><div class="lh"><span class="pill" style="background:#1F5FAE">งาน · Work</span><span class="n">2 แท็บ</span></div>{station(5, '#1F5FAE')}{station(3, '#1F5FAE')}</div>
<div class="line"><span class="rail" style="background:#B7C0C6"></span><div class="lh"><span class="pill" style="background:#5F6B73">อื่น ๆ · Other</span></div>{station(6, '#5F6B73')}</div>
<div class="newt">{icon('plus')}<span>แท็บใหม่ · New tab</span><span class="grow"></span><span style="color:#5F6A72;font-size:11.5px;padding-right:8px">Ctrl T</span></div>
<div class="dl"><div class="hd">ดาวน์โหลด · Downloads</div>
<div class="r">{icon('dl', 'color:#1F7A35')}<span class="grow ell">รายงานประจำปี-2569.pdf</span><span style="color:#5B6670">62%</span></div><div class="trk"><i></i><b></b></div>
<div class="r">{icon('check', 'color:#1F7A35')}<span class="grow ell">photos-amphawa.zip</span><span style="color:#1F5FAE">เปิด</span></div></div>
</div>
<div class="right"><div class="tb"><span class="btn b">{icon('side', 'width:18px;height:18px')}</span><span class="btn b">{icon('back', 'width:18px;height:18px')}</span><span class="btn b off">{icon('fwd', 'width:18px;height:18px')}</span><span class="btn b">{icon('reload', 'width:18px;height:18px')}</span>
<div class="addr">{icon('lock', 'width:15px;height:15px;color:#2E7D3A')}<span class="grow ell">{HOST}<span class="path">{PATH}</span></span><span class="btn b" style="width:30px;height:30px;color:#1F5FAE">{icon('starf', 'width:17px;height:17px')}</span></div>
<span class="btn b">{icon('menu', 'width:18px;height:18px')}</span></div>
<div class="content">{PAGE}</div>
<div class="upd"><span class="ic">{icon('up', 'width:16px;height:16px;color:#fff;stroke-width:2')}</span><span class="tt"><span class="th">ResinCore 0.4.0 พร้อมแล้ว รีสตาร์ตเพื่ออัปเดต</span><span class="en">Version 0.4.0 is ready · restart to update</span></span><span class="pb">รีสตาร์ต · Restart</span><span class="gb">ภายหลัง · Later</span></div>
</div></div></div>"""
    return page_html("2 · Transit", css, body)


# --------------------------------------------------------------------------------------------
# 3. Official Thai: Sarabun as the UI face, the address reads like a letterhead identity line.
# --------------------------------------------------------------------------------------------

def m3():
    css = """
body { font-family: 'Sarabun', 'Noto Sans', sans-serif; }
.cap { height: 50px; flex: none; background: #E9EDF4; display: flex; align-items: flex-end; padding-left: 12px; gap: 2px; }
.appi { align-self: flex-start; display: flex; align-items: center; gap: 8px; height: 40px; padding-right: 10px; color: #13284B; font-size: 14px; }
.tab { height: 42px; width: 236px; display: flex; align-items: center; gap: 10px; padding: 0 10px 0 14px; font-size: 15px; color: #33435E; border-radius: 8px 8px 0 0; }
.tab.on { background: #fff; color: #0D1B33; }
.tab.pin { width: 46px; justify-content: center; padding: 0; }
.tab .x { color: #56647C; }
.newt { width: 36px; height: 36px; margin-bottom: 3px; display: flex; align-items: center; justify-content: center; color: #33435E; }
.tb { height: 60px; flex: none; display: flex; align-items: center; gap: 4px; padding: 0 12px; background: #fff; border-bottom: 1px solid #DCE2EC; }
.lb { display: flex; flex-direction: column; align-items: center; justify-content: center; width: 58px; height: 50px; border-radius: 6px; color: #13284B; font-size: 12.5px; line-height: 1.3; gap: 2px; }
.lb.off { color: #B3BCCB; }
.addr { flex: 1; height: 44px; margin: 0 10px; border-radius: 6px; border: 1px solid #C9D2E0; display: flex; align-items: stretch; font-size: 16px; overflow: hidden; position: relative; }
.addr .id { display: flex; flex-direction: column; justify-content: center; padding: 0 14px; background: #EEF5EE; color: #1E5B2A; line-height: 1.25; border-right: 1px solid #C9D2E0; }
.addr .id b { font-weight: normal; font-size: 14px; display: flex; align-items: center; gap: 6px; }
.addr .id small { font-size: 12px; color: #3D6846; font-family: 'Noto Sans'; }
.addr .u { flex: 1; display: flex; align-items: center; padding: 0 12px; gap: 10px; min-width: 0; }
.addr .host { color: #0D1B33; } .addr .path { color: #56647C; }
.content { flex: 1; min-height: 0; }
.content .pg, .content .pg p { font-family: 'Sarabun', 'Noto Sans', sans-serif; }
.content .pg p { font-size: 18px; line-height: 1.75; }
.content .pg .en { font-family: 'Noto Sans'; font-size: 14.5px; }
.content .pg h1 { font-size: 36px; line-height: 1.5; }
.bar { height: 60px; flex: none; display: flex; align-items: center; gap: 16px; padding: 0 18px; background: #F3F6FA; border-top: 1px solid #DCE2EC; font-size: 15.5px; color: #13284B; }
.ic { width: 34px; height: 34px; border-radius: 17px; background: #DCE6F7; color: #2445A8; display: flex; align-items: center; justify-content: center; }
.two { display: flex; flex-direction: column; line-height: 1.35; }
.two small { font-family: 'Noto Sans'; font-size: 12px; color: #5A6A84; }
.pb { height: 38px; padding: 0 18px; border-radius: 6px; background: #2445A8; color: #fff; display: flex; align-items: center; font-size: 15.5px; }
.gb { height: 38px; padding: 0 16px; border-radius: 6px; border: 1px solid #C9D2E0; color: #13284B; display: flex; align-items: center; font-size: 15.5px; background: #fff; }
.status { position: absolute; left: 0; bottom: 0; background: #fff; border: 1px solid #DCE2EC; border-left: 0; border-bottom: 0; border-radius: 0 6px 0 0; padding: 4px 14px; font-size: 13.5px; color: #33435E; }
"""
    alt = {"Vec in std::vec — Rust": "ปุ่มกดญี่ปุ่น — คีย์บอร์ด", "ประวัติ · History": "ประวัติการเข้าชม",
           "Mail — กล่องจดหมาย": "Mail"}
    tabs = []
    for letter, color, title, host, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="tab pin">{fav(letter, color, 18)}</div>')
            continue
        t = alt.get(title, title)
        lead = spin("#D3DBE8", "#2445A8", 15) if st == "loading" else fav(letter, color, 18)
        on = " on" if st == "active" else ""
        tabs.append(f'<div class="tab{on}">{lead}<span class="grow ell">{t}</span><span class="x">{icon("close", "width:15px;height:15px")}</span></div>')

    def lb(ic, th, en, off=False):
        return (f'<span class="lb{" off" if off else ""}">{icon(ic, "width:19px;height:19px")}<span>{th}</span></span>')
    body = f"""<div class="win">
<div class="cap"><span class="appi">{icon('app', 'width:18px;height:18px;color:#2445A8')}</span>{''.join(tabs[:6])}<div class="newt">{icon('plus', 'width:18px;height:18px')}</div><span class="grow"></span>{caps(40, '#13284B')}</div>
<div class="tb">{lb('back', 'ย้อน', 'Back')}{lb('fwd', 'ถัดไป', 'Forward', True)}{lb('reload', 'โหลดใหม่', 'Reload')}
<div class="addr"><span class="id"><b>{icon('lock', 'width:14px;height:14px')}เชื่อมต่อปลอดภัย</b><small>Secure connection</small></span>
<span class="u"><span class="grow ell"><span class="host">https://เที่ยวไทย.ตัวอย่าง.ไทย</span><span class="path">/อัมพวา/ตลาดน้ำ</span></span><span style="color:#2445A8">{icon('starf', 'width:19px;height:19px')}</span></span></div>
{lb('book', 'บุ๊กมาร์ก', 'Bookmarks')}{lb('dl', 'ดาวน์โหลด', 'Downloads')}{lb('menu', 'เมนู', 'Menu')}</div>
<div class="content" style="position:relative">{PAGE}<div class="status">กำลังโหลด สูตรต้มยำกุ้งน้ำข้น… ๗๐%</div></div>
<div class="bar"><span class="ic">{icon('up', 'width:17px;height:17px;stroke-width:2')}</span>
<div class="two grow"><span>มีรุ่นใหม่ ๐.๔.๐ พร้อมติดตั้ง ปิดแล้วเปิดใหม่เพื่ออัปเดต</span><small>ResinCore 0.4.0 is ready · restart to update · 7 Dec 2026</small></div>
<span class="pb">เปิดใหม่เดี๋ยวนี้</span><span class="gb">ไว้ทีหลัง</span></div>
</div>"""
    return page_html("3 · Official Thai", css, body)


# --------------------------------------------------------------------------------------------
# 4. Lacquer & gold: dark, one dense row, command-first (power users).
# --------------------------------------------------------------------------------------------

def m4():
    css = """
.win { background: #121110; color: #EDE7DC; }
.row { height: 44px; flex: none; display: flex; align-items: center; gap: 2px; padding-left: 8px; }
.row .caps span { color: #CFC7B9; }
.b { width: 32px; height: 32px; border-radius: 4px; color: #D8D0C2; }
.b.off { color: #5C564E; }
.cmd { width: 440px; flex: none; height: 32px; margin: 0 10px 0 6px; border-radius: 4px; background: #1E1C1A; border: 1px solid #C9A24A;
       display: flex; align-items: center; gap: 8px; padding: 0 10px; font-size: 13.5px; }
.cmd .caret { width: 1px; height: 17px; background: #E2BD63; }
.cmd .hint { margin-left: auto; color: #A0988A; font-size: 12px; }
.t { height: 30px; width: 168px; flex: 0 1 168px; min-width: 40px; display: flex; align-items: center; gap: 7px; padding: 0 9px; border-radius: 4px; font-size: 12px; color: #AFA697; }
.t.on { background: #2A2724; color: #F5EFE4; border: 1px solid #4A4339; }
.t.pin { width: 32px; flex: none; padding: 0 8px; }
.cnt { height: 22px; padding: 0 7px; border: 1px solid #4A4339; border-radius: 4px; font-size: 11px; color: #AFA697; display: flex; align-items: center; margin: 0 4px; }
.content { flex: 1; min-height: 0; position: relative; }
.scrim { position: absolute; inset: 0; background: rgba(10,9,8,.62); }
.panel { position: absolute; top: 4px; left: 116px; width: 640px; background: #1B1917; border: 1px solid #3A352E; border-radius: 8px; padding: 6px; font-size: 13.5px; }
.sec { display: flex; justify-content: space-between; font-size: 12px; color: #A0988A; padding: 10px 10px 5px; }
.it { height: 38px; display: flex; align-items: center; gap: 12px; padding: 0 10px; border-radius: 4px; color: #E4DCCF; border: 1px solid transparent; }
.it.sel { background: #2A2418; border-color: #C9A24A; color: #FFF8EA; }
.it svg { color: #A79E8F; } .it.sel svg { color: #E2BD63; }
.it .u { color: #A0988A; font-size: 12px; }
.it .k { margin-left: auto; display: flex; gap: 4px; }
.it .k span { color: #A79E8F; font-size: 11px; border: 1px solid #4A4339; border-radius: 3px; padding: 0 5px; line-height: 18px; }
.hl { color: #E2BD63; }
.foot { display: flex; gap: 16px; padding: 10px 10px 4px; border-top: 1px solid #2E2A25; margin-top: 6px; font-size: 12px; color: #A0988A; }
.toast { position: absolute; right: 12px; bottom: 12px; display: flex; align-items: center; gap: 10px; height: 36px; padding: 0 12px; border-radius: 6px; background: #1B1917; border: 1px solid #3A352E; font-size: 12.5px; color: #E4DCCF; }
.trk { width: 90px; height: 3px; border-radius: 2px; background: #3A352E; }
.trk i { display: block; width: 62%; height: 100%; background: #C9A24A; border-radius: 2px; }
"""
    tabs = []
    for letter, color, title, host, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="t pin">{fav(letter, color)}</div>')
            continue
        lead = spin("#3A352E", "#E2BD63", 13) if st == "loading" else fav(letter, color)
        on = " on" if st == "active" else ""
        tabs.append(f'<div class="t{on}">{lead}<span class="grow ell">{title}</span></div>')
    res = [
        ("sel", "search", "ต้มยำกุ้ง<span class='hl'>น้ำข้น</span>", "ค้นหา · Search", ["Enter"]),
        ("", "hist", "สูตรต้มยำกุ้งน้ำข้น ก็ได้ไม่ยาก", "recipes.example/tomyum", []),
        ("", "tab", "สลับไปแท็บ · Switch to tab: สูตรต้มยำกุ้ง…", "แท็บที่ 5", ["Ctrl", "5"]),
        ("", "book", "ต้มยำกุ้ง — ตำรับชาววัง", "bookmarks · food", []),
    ]
    acts = [
        ("", "hist", "เปิดประวัติ · Open history", "resincore://history", ["Ctrl", "H"]),
        ("", "dl", "ดาวน์โหลด · Downloads", "resincore://downloads", ["Ctrl", "J"]),
        ("", "shield", "ล้างข้อมูลการท่องเว็บ · Clear browsing data", "", ["Ctrl", "Shift", "Del"]),
    ]

    def row(r):
        cls, ic, a, b, keys = r
        k = "".join(f"<span>{x}</span>" for x in keys)
        return f'<div class="it {cls}">{icon(ic)}<span>{a}</span><span class="u">{b}</span><span class="k">{k}</span></div>'
    body = f"""<div class="win">
<div class="row"><span class="btn b">{icon('back')}</span><span class="btn b off">{icon('fwd')}</span><span class="btn b">{icon('reload')}</span>
<div class="cmd">{icon('search', 'color:#E2BD63')}<span>ต้มยำกุ้ง</span><span class="caret"></span><span class="hint">ที่อยู่ · ค้นหา · คำสั่ง</span></div>
{''.join(tabs)}<span class="btn b">{icon('plus')}</span><span class="cnt">7</span><span class="grow"></span><span class="btn b">{icon('dl')}</span><span class="btn b">{icon('menu')}</span>{caps(44, '#CFC7B9')}</div>
<div class="content">{PAGE}<div class="scrim"></div>
<div class="panel"><div class="sec"><span>ผลลัพธ์ · Results</span><span>↑↓ เลือก · Enter เปิด</span></div>{''.join(row(r) for r in res)}
<div class="sec"><span>คำสั่ง · Commands</span><span>พิมพ์ &gt; เพื่อดูคำสั่งทั้งหมด</span></div>{''.join(row(r) for r in acts)}
<div class="foot"><span>Ctrl L ที่อยู่</span><span>Ctrl K คำสั่ง</span><span>Ctrl Shift A ค้นหาแท็บ</span></div></div>
<div class="toast">{icon('dl', 'color:#E2BD63')}<span>รายงานประจำปี-2569.pdf</span><span class="trk"><i></i></span><span style="color:#A0988A">62%</span></div>
</div></div>"""
    return page_html("4 · Lacquer", css, body)


# --------------------------------------------------------------------------------------------
# 5. Fluent: Windows 11 played straight; downloads in a flyout, update in an InfoBar.
# --------------------------------------------------------------------------------------------

def m5():
    css = """
.win { background: #EEF0F3; }
.cap { height: 42px; flex: none; display: flex; align-items: flex-end; padding-left: 8px; gap: 0; }
.tab { position: relative; height: 34px; width: 228px; display: flex; align-items: center; gap: 9px; padding: 0 8px 0 12px; font-size: 12px; color: #1B1B1B; border-radius: 8px 8px 0 0; }
.tab + .tab::after { content: ''; position: absolute; left: 0; top: 10px; height: 14px; width: 1px; background: #C6CAD0; }
.tab.on::after, .tab.on + .tab::after { display: none; }
.tab.pin { width: 40px; justify-content: center; padding: 0; }
.tab.on { background: #FAFAFA; }
.tab .x { color: #5F6368; }
.newt { width: 32px; height: 32px; margin: 0 0 1px 4px; display: flex; align-items: center; justify-content: center; color: #1B1B1B; border-radius: 4px; }
.tb { height: 46px; flex: none; background: #FAFAFA; display: flex; align-items: center; gap: 2px; padding: 0 6px; }
.b { width: 36px; height: 34px; border-radius: 4px; color: #1B1B1B; }
.b.off { color: #A0A0A0; }
.b.act { background: #EAEAEA; }
.addr { flex: 1; height: 34px; margin: 0 8px; border-radius: 4px; background: #fff; border: 1px solid #E3E3E3; border-bottom-color: #8A8A8A;
        display: flex; align-items: center; gap: 10px; padding: 0 4px 0 12px; font-size: 14px; }
.addr .path { color: #6A6A6A; }
.content { flex: 1; min-height: 0; position: relative; background: #FAFAFA; padding: 0 6px 6px; display: flex; flex-direction: column; gap: 6px; }
.info { height: 48px; flex: none; display: flex; align-items: center; gap: 12px; padding: 0 8px 0 16px; border-radius: 4px; background: #EFF4F9; border: 1px solid #DBE5F0; font-size: 13.5px; }
.info b { font-weight: normal; -webkit-text-stroke: .35px currentColor; }
.info .ic { width: 18px; height: 18px; border-radius: 9px; background: #005FB8; display: flex; align-items: center; justify-content: center; }
.acc { height: 32px; padding: 0 14px; border-radius: 4px; background: #005FB8; color: #fff; display: flex; align-items: center; font-size: 13px; }
.sec { height: 32px; padding: 0 14px; border-radius: 4px; background: #FBFBFB; border: 1px solid #E5E5E5; display: flex; align-items: center; font-size: 13px; }
.view { flex: 1; min-height: 0; border-radius: 8px; border: 1px solid #E5E5E5; overflow: hidden; }
.fly { position: absolute; right: 52px; top: 4px; width: 380px; background: #F9F9F9; border: 1px solid #D9D9D9; border-radius: 8px; padding: 12px 4px 4px; font-size: 13px; }
.fly .hd { display: flex; align-items: center; padding: 0 12px 8px; font-size: 14px; }
.fly .hd .i2 { color: #5F5F5F; margin-left: 10px; }
.fi { display: flex; align-items: center; gap: 12px; padding: 10px 12px; border-radius: 4px; }
.fi.h { background: #EDEDED; }
.fi .f { width: 36px; height: 36px; border-radius: 4px; background: #fff; border: 1px solid #E0E0E0; display: flex; align-items: center; justify-content: center; color: #C42B1C; font-size: 11px; flex: none; }
.fi .tt { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 3px; }
.fi .sub { color: #5F5F5F; font-size: 12px; }
.pr { height: 3px; border-radius: 2px; background: #D6D6D6; }
.pr i { display: block; width: 62%; height: 100%; border-radius: 2px; background: #005FB8; }
.fly .ft { border-top: 1px solid #E5E5E5; margin-top: 4px; padding: 10px 12px 8px; color: #005FB8; }
"""
    tabs = []
    for letter, color, title, host, st in TABS:
        if st == "pinned":
            tabs.append(f'<div class="tab pin">{fav(letter, color)}</div>')
            continue
        lead = spin("#D3D3D3", "#005FB8") if st == "loading" else fav(letter, color)
        on = " on" if st == "active" else ""
        tabs.append(f'<div class="tab{on}">{lead}<span class="grow ell">{title}</span><span class="x">{icon("close", "width:14px;height:14px")}</span></div>')
    body = f"""<div class="win">
<div class="cap">{''.join(tabs[:6])}<div class="newt">{icon('plus')}</div><span class="grow"></span>{caps(32, '#1B1B1B')}</div>
<div class="tb"><span class="btn b">{icon('back', 'width:17px;height:17px')}</span><span class="btn b off">{icon('fwd', 'width:17px;height:17px')}</span><span class="btn b">{icon('reload', 'width:17px;height:17px')}</span>
<div class="addr">{icon('lock', 'width:15px;height:15px;color:#1B1B1B')}<span class="grow ell">https://{HOST}<span class="path">{PATH}</span></span><span class="btn b" style="width:30px;height:28px;color:#005FB8">{icon('starf', 'width:17px;height:17px')}</span></div>
<span class="btn b act">{icon('dl', 'width:17px;height:17px')}</span><span class="btn b">{icon('menu', 'width:17px;height:17px')}</span></div>
<div class="content">
<div class="info"><span class="ic">{icon('info', 'width:14px;height:14px;color:#fff;stroke-width:2')}</span><b>มีอัปเดต</b><span>ResinCore 0.4.0 พร้อมติดตั้ง · Restart to finish updating</span><span class="acc">รีสตาร์ต</span><span class="sec">ภายหลัง</span><span class="grow"></span><span class="btn b" style="width:32px;height:32px">{icon('close', 'width:14px;height:14px')}</span></div>
<div class="view">{PAGE}</div>
<div class="fly"><div class="hd"><span class="grow">ดาวน์โหลด · Downloads</span><span class="i2">{icon('folder')}</span><span class="i2">{icon('search')}</span><span class="i2">{icon('menu')}</span></div>
<div class="fi h"><span class="f">PDF</span><span class="tt"><span class="ell">รายงานประจำปี-2569.pdf</span><span class="pr"><i></i></span><span class="sub">1.5 / 2.4 MB · เหลือ ๓ วินาที</span></span>{icon('close', 'width:14px;height:14px;color:#5F5F5F')}</div>
<div class="fi"><span class="f" style="color:#8A6D00">ZIP</span><span class="tt"><span class="ell">photos-amphawa.zip</span><span class="sub" style="color:#005FB8">เปิดไฟล์ · Open file</span></span>{icon('folder', 'color:#5F5F5F')}</div>
<div class="ft">ดาวน์โหลดทั้งหมด · See all downloads</div></div>
</div></div>"""
    return page_html("5 · Fluent", css, body)


# --------------------------------------------------------------------------------------------
# 6–8. Fusion: Resin (amber, pour) + Transit (tab lines) + Opera-style rail and speed dial +
# Safari-style unified bar (centred address that shows the site, progress in the field).
# User-friendly first: every rail icon has a label, big targets, plain Thai wording.
# --------------------------------------------------------------------------------------------

FUSION_CSS = """
.seg { display: flex; height: 30px; border: 1px solid #D8C4A6; border-radius: 6px; overflow: hidden; font-size: 12.5px; background: #fff; flex: none; }
.seg span { display: flex; align-items: center; gap: 5px; padding: 0 10px; color: #4A3826; }
.seg span.on { background: #8F4F0B; color: #fff; }
.seg.full { margin: 0 0 14px; height: 32px; }
.seg.full span { flex: 1; justify-content: center; }
.top { height: 52px; flex: none; background: #8F4F0B; display: flex; align-items: center; color: #FFF1DC; position: relative; }
.top .caps span { color: #FFF1DC; }
.top .lft { display: flex; align-items: center; gap: 2px; padding-left: 10px; width: 330px; flex: none; }
.mark { width: 36px; height: 36px; display: flex; align-items: center; justify-content: center; color: #FFC970; }
.tb { width: 40px; height: 40px; border-radius: 6px; color: #FFF1DC; }
.tb.off { color: rgba(255,241,220,.42); }
.mid { flex: 1; display: flex; justify-content: center; min-width: 0; }
.pill { position: relative; width: 600px; height: 38px; border-radius: 8px; background: rgba(40,20,0,.28); border: 1px solid rgba(255,241,220,.22);
        display: flex; align-items: center; gap: 10px; padding: 0 6px 0 12px; font-size: 14.5px; overflow: hidden; }
.pill > * { position: relative; }
.pill .safe { display: flex; align-items: center; gap: 6px; height: 26px; padding: 0 10px; border-radius: 13px; background: #FFF1DC; color: #2F5E1F; font-size: 12.5px; }
.pill .site { flex: 1; text-align: center; color: #FFFFFF; }
.pill .site small { color: #FFE2BA; font-size: 12.5px; margin-left: 6px; }
.pill.focus { background: #FFFDF8; border: 2px solid #FFC970; color: #2B1C0E; }
.pill.focus .ph { color: #6E5A44; flex: 1; }
.pill .pour { position: absolute; left: 0; top: 0; bottom: 0; background: rgba(255,201,112,.22); }
.rt { display: flex; align-items: center; gap: 2px; padding-right: 4px; }
.body { flex: 1; min-height: 0; display: flex; }
.rail { width: 72px; flex: none; background: #2A1E14; display: flex; flex-direction: column; align-items: center; padding: 10px 0; gap: 4px; }
.ri { width: 60px; display: flex; flex-direction: column; align-items: center; gap: 4px; padding: 7px 0 6px; border-radius: 8px; color: #EADCC8; font-size: 12px; position: relative; }
.ri .ic { width: 34px; height: 34px; border-radius: 8px; display: flex; align-items: center; justify-content: center; position: relative; overflow: hidden; }
.ri.on { background: #3E2D1E; color: #FFFFFF; }
.ri .ws { width: 34px; height: 34px; border-radius: 17px; display: flex; align-items: center; justify-content: center; color: #fff; font-size: 18px; font-family: 'Sarabun', sans-serif; }
.ri.on .ws { outline: 2px solid #FFC970; outline-offset: 2px; }
.ri .badge { position: absolute; right: 8px; top: 4px; width: 9px; height: 9px; border-radius: 5px; background: #FFC970; border: 2px solid #2A1E14; }
.ri .pf { position: absolute; left: 0; bottom: 0; right: 0; height: 62%; background: rgba(255,201,112,.30); }
.sep { width: 40px; height: 1px; background: #4A3826; margin: 6px 0; }
.panel { width: 258px; flex: none; background: #FBF6EE; border-right: 1px solid #E9DCC9; display: flex; flex-direction: column; padding: 12px 10px 10px; }
.ph1 { display: flex; align-items: center; gap: 8px; padding: 0 4px 10px; }
.ph1 .pl { height: 26px; padding: 0 12px; border-radius: 13px; background: #1F7A35; color: #fff; display: flex; align-items: center; font-size: 13px; }
.ph1 .n { color: #5F5143; font-size: 12.5px; }
.lineb { position: relative; padding-left: 24px; }
.lineb .rl { position: absolute; left: 11px; top: 8px; bottom: 22px; width: 4px; border-radius: 2px; background: #1F7A35; }
.st { position: relative; display: flex; align-items: center; gap: 10px; height: 52px; padding: 0 8px 0 10px; border-radius: 8px; overflow: hidden; }
.st > * { position: relative; }
.st .pour { position: absolute; left: 0; top: 0; bottom: 0; width: 64%; background: rgba(214,140,30,.16); }
.st .dot { position: absolute; left: -19px; top: 20px; width: 12px; height: 12px; border-radius: 6px; background: #FBF6EE; border: 3px solid #1F7A35; }
.st .tt { display: flex; flex-direction: column; min-width: 0; flex: 1; line-height: 1.4; }
.st .th { font-size: 14px; color: #21170D; }
.st .en { font-size: 12px; color: #5F5143; }
.st.on { background: #FFFFFF; border: 1px solid #E2D2BC; }
.st.on .dot { background: #1F7A35; width: 14px; height: 14px; left: -20px; top: 18px; border-radius: 7px; }
.st .x { color: #6E5A44; }
.newt { display: flex; align-items: center; gap: 10px; height: 44px; margin: 6px 0 0 24px; padding: 0 12px; border-radius: 8px; border: 1px dashed #CDB797; color: #4A3826; font-size: 14px; }
.newt .k { margin-left: auto; font-size: 12px; color: #6E5A44; }
.sign { margin-top: auto; background: #10305A; color: #fff; border-radius: 8px; padding: 12px; font-size: 13.5px; }
.sign small { display: block; color: #C3D1E4; font-size: 12px; margin: 2px 0 10px; }
.sign .row2 { display: flex; gap: 8px; }
.sign .pb { flex: 1; height: 34px; border-radius: 6px; background: #fff; color: #10305A; display: flex; align-items: center; justify-content: center; }
.sign .gb { height: 34px; padding: 0 12px; border-radius: 6px; color: #DCE5F1; display: flex; align-items: center; border: 1px solid #3A5A84; }
.content { flex: 1; min-width: 0; position: relative; }
.toast { position: absolute; left: 16px; bottom: 16px; display: flex; align-items: center; gap: 12px; height: 48px; padding: 0 8px 0 14px; border-radius: 8px; background: #FFFFFF; border: 1px solid #E2D2BC; font-size: 13.5px; color: #21170D; }
.toast .lit { width: 10px; height: 10px; border-radius: 5px; background: #B4680F; }
.toast .act { height: 34px; padding: 0 14px; border-radius: 6px; background: #8F4F0B; color: #fff; display: flex; align-items: center; }
.toast .sub { color: #5F5143; font-size: 12.5px; }
"""


def fusion_top(pill_html):
    return (f'<div class="top"><div class="lft"><span class="mark">{icon("app", "width:20px;height:20px")}</span>'
            f'<span class="btn tb">{icon("side", "width:19px;height:19px")}</span>'
            f'<span class="btn tb">{icon("back", "width:19px;height:19px")}</span>'
            f'<span class="btn tb off">{icon("fwd", "width:19px;height:19px")}</span>'
            f'<span class="btn tb">{icon("reload", "width:19px;height:19px")}</span></div>'
            f'<div class="mid">{pill_html}</div>'
            f'<div class="rt"><span class="btn tb">{icon("star", "width:19px;height:19px")}</span>'
            f'<span class="btn tb">{icon("menu", "width:19px;height:19px")}</span></div>{caps(52, "#FFF1DC")}</div>')


def fusion_rail(on="trip", dl_badge=True):
    def ri(label, inner, cls=""):
        return f'<div class="ri {cls}">{inner}<span>{label}</span></div>'
    ws = (ri("ทริป", '<span class="ws" style="background:#1F7A35">ท</span>', "on" if on == "trip" else "") +
          ri("งาน", '<span class="ws" style="background:#1F5FAE">ง</span>') +
          ri("เพิ่ม", f'<span class="ic" style="border:1px dashed #6E5A44">{icon("plus", "width:18px;height:18px")}</span>'))
    pins = (ri("อีเมล", f'<span class="ic" style="background:#2D6BCF;color:#fff;font-size:15px">M</span>') +
            ri("ปฏิทิน", f'<span class="ic" style="background:#17775E;color:#fff;font-size:15px">C</span>'))
    badge = '<span class="badge"></span>' if dl_badge else ""
    tools = (ri("ดาวน์โหลด", f'<span class="ic" style="background:#3E2D1E"><span class="pf"></span>{icon("dl", "width:19px;height:19px;position:relative")}</span>{badge}') +
             ri("ประวัติ", f'<span class="ic">{icon("hist", "width:19px;height:19px")}</span>') +
             ri("บุ๊กมาร์ก", f'<span class="ic">{icon("book", "width:19px;height:19px")}</span>'))
    settings = f'<span class="ic">{icon("gear", "width:19px;height:19px")}</span>'
    return f'<div class="rail">{ws}<div class="sep"></div>{pins}<div class="sep"></div>{tools}<span class="grow"></span>{ri("ตั้งค่า", settings)}</div>'


def tab_switch(on, full=False):
    top = ' class="on"' if on == "top" else ""
    side = ' class="on"' if on == "side" else ""
    return (f'<div class="seg{" full" if full else ""}" title="แสดงแท็บ"><span{top}>{icon("tab", "width:14px;height:14px")}ด้านบน</span>'
            f'<span{side}>{icon("side", "width:14px;height:14px")}ด้านข้าง</span></div>')


def fusion_panel(active):
    rows = [
        ("T", "#A65A0B", "คู่มือเที่ยวตลาดน้ำอัมพวา", "travel.example", "page"),
        ("S", "#2E7D4F", "สูตรต้มยำกุ้งน้ำข้น ก็ได้ไม่ยาก", "กำลังโหลด… recipes.example", "loading"),
        ("R", "#3F5FA8", "จองตั๋วรถไฟ กรุงเทพฯ–หัวหิน", "rail.example", ""),
    ]
    if active == "newtab":
        rows.append(("+", "#8F4F0B", "แท็บใหม่", "New tab", "newtab"))
    out = []
    for letter, col, th, en, st in rows:
        on = (st == "page" and active == "page") or (st == "newtab")
        lead = spin("#E9DCC9", "#B4680F", 15) if st == "loading" else fav(letter, col, 18)
        pour = '<span class="pour"></span>' if st == "loading" else ""
        x = f'<span class="x">{icon("close", "width:15px;height:15px")}</span>' if on else ""
        out.append(f'<div class="st{" on" if on else ""}">{pour}<span class="dot"></span>{lead}'
                   f'<span class="tt"><span class="th ell">{th}</span><span class="en ell">{en}</span></span>{x}</div>')
    return (f'<div class="panel">{tab_switch("side", True)}<div class="ph1"><span class="pl">ทริปอัมพวา</span><span class="n">{len(rows)} แท็บ</span></div>'
            f'<div class="lineb"><span class="rl"></span>{"".join(out)}</div>'
            f'<div class="newt">{icon("plus", "width:18px;height:18px")}<span>เปิดแท็บใหม่</span><span class="k">Ctrl T</span></div>'
            f'<div class="sign">มีรุ่นใหม่ 0.4.0 พร้อมติดตั้ง<small>ปิดแล้วเปิดใหม่เพื่ออัปเดต · Restart to update</small>'
            f'<div class="row2"><span class="pb">อัปเดตเลย</span><span class="gb">ภายหลัง</span></div></div></div>')


def m6():
    pill = (f'<div class="pill"><span class="safe">{icon("lock", "width:13px;height:13px")}ปลอดภัย</span>'
            f'<span class="site">travel.example<small>คู่มือเที่ยวตลาดน้ำอัมพวา</small></span>'
            f'<span class="btn tb" style="width:30px;height:30px">{icon("search", "width:16px;height:16px")}</span></div>')
    toast = (f'<div class="toast"><span class="lit"></span><span>photos-amphawa.zip</span><span class="sub">ดาวน์โหลดเสร็จแล้ว</span>'
             f'<span class="act">เปิดไฟล์</span><span class="btn" style="width:32px;height:32px;color:#6E5A44">{icon("close", "width:15px;height:15px")}</span></div>')
    body = f"""<div class="win">{fusion_top(pill)}
<div class="body">{fusion_rail()}{fusion_panel('page')}
<div class="content">{PAGE}{toast}</div></div></div>"""
    return page_html("6 · Fusion: tabs on the side", FUSION_CSS, body)


NT_CSS = """
.nt { height: 100%; background: #FFFDF8; display: flex; flex-direction: column; align-items: center; padding-top: 70px; }
.nt h1 { font-weight: normal; font-size: 30px; color: #21170D; }
.nt .d { color: #5F5143; font-size: 14px; margin: 4px 0 34px; }
.dial { display: grid; grid-template-columns: repeat(4, 196px); gap: 18px; }
.tile { height: 150px; border-radius: 10px; background: #fff; border: 1px solid #E9DCC9; display: flex; flex-direction: column; overflow: hidden; }
.tile .art { flex: 1; display: flex; align-items: center; justify-content: center; color: #fff; font-size: 34px; font-family: 'Sarabun', sans-serif; }
.tile .lb { height: 52px; padding: 7px 12px; line-height: 1.35; }
.tile .lb b { font-weight: normal; display: block; font-size: 14px; color: #21170D; }
.tile .lb span { font-size: 12px; color: #5F5143; }
.tile.add { border-style: dashed; border-color: #CDB797; align-items: center; justify-content: center; color: #4A3826; gap: 8px; font-size: 14px; }
.hint { margin-top: 30px; display: flex; gap: 10px; align-items: center; color: #4A3826; font-size: 13.5px; background: #F6EDE0; border-radius: 8px; padding: 10px 14px; }
"""


def m7():
    pill = (f'<div class="pill focus">{icon("search", "width:17px;height:17px;color:#8F4F0B")}'
            f'<span class="ph">พิมพ์ชื่อเว็บหรือคำที่อยากค้นหา</span>'
            f'<span style="font-size:12px;color:#6E5A44;padding-right:8px">Enter เพื่อไป</span></div>')
    tiles = [("ข่าววันนี้", "news.example", "#B3261E", "ข"), ("ธนาคาร", "bank.example", "#1F5FAE", "ธ"),
             ("ช้อปปิ้ง", "shop.example", "#C2410C", "ช"), ("ยื่นภาษีออนไลน์", "tax.example", "#13284B", "ภ"),
             ("แผนที่", "maps.example", "#1F7A35", "แ"), ("ห้องเรียน", "learn.example", "#6A4C93", "ร"),
             ("สูตรอาหาร", "recipes.example", "#2E7D4F", "ส")]
    t = "".join(f'<div class="tile"><div class="art" style="background:{c}">{l}</div><div class="lb"><b>{n}</b><span>{h}</span></div></div>' for n, h, c, l in tiles)
    t += f'<div class="tile add">{icon("plus", "width:22px;height:22px")}<span>เพิ่มเว็บโปรด</span></div>'
    nt = (f'<div class="nt"><h1>สวัสดีตอนเย็น</h1><div class="d">วันจันทร์ที่ 7 ธันวาคม 2569 · Good evening</div>'
          f'<div class="dial">{t}</div>'
          f'<div class="hint">{icon("info", "width:18px;height:18px;color:#8F4F0B")}แท็บของทริปนี้อยู่ทางซ้าย กด “งาน” ที่แถบซ้ายเพื่อสลับไปชุดแท็บงาน</div></div>')
    body = f"""<div class="win">{fusion_top(pill)}
<div class="body">{fusion_rail(dl_badge=False)}{fusion_panel('newtab')}
<div class="content">{nt}</div></div></div>"""
    return page_html("8 · Fusion: new tab", FUSION_CSS + NT_CSS, body)


CP_CSS = """
.row { height: 44px; flex: none; background: #8F4F0B; display: flex; align-items: center; gap: 4px; padding-left: 8px; color: #FFF1DC; }
.row .caps span { color: #FFF1DC; }
.ct { position: relative; height: 32px; width: 150px; flex: 0 1 150px; min-width: 40px; display: flex; align-items: center; gap: 8px; padding: 0 10px; border-radius: 6px; font-size: 12.5px; overflow: hidden; }
.ct > * { position: relative; }
.ct .pour { position: absolute; left: 0; top: 0; bottom: 0; width: 64%; background: rgba(255,201,112,.22); }
.ct.on { flex: 0 1 520px; width: 520px; background: rgba(40,20,0,.28); border: 1px solid rgba(255,241,220,.3); font-size: 13.5px; }
.ct.on .safe { display: flex; align-items: center; gap: 5px; height: 22px; padding: 0 8px; border-radius: 11px; background: #FFF1DC; color: #2F5E1F; font-size: 12px; }
.ct.pin { width: 36px; flex: none; padding: 0 9px; }
.lg { width: 4px; height: 20px; border-radius: 2px; margin: 0 4px; }
.cnt { height: 24px; padding: 0 8px; border: 1px solid rgba(255,241,220,.4); border-radius: 5px; font-size: 12px; display: flex; align-items: center; }
"""


def m8():
    tabs = (f'<div class="ct pin">{fav("M", "#2D6BCF")}</div><div class="ct pin">{fav("C", "#17775E")}</div>'
            f'<span class="lg" style="background:#5FD07A"></span>'
            f'<div class="ct on">{fav("T", "#A65A0B")}<span class="safe">{icon("lock", "width:12px;height:12px")}ปลอดภัย</span>'
            f'<span class="grow ell">travel.example<span style="color:#FFE2BA">{PATH}</span></span>'
            f'<span class="btn" style="width:26px;height:26px">{icon("star", "width:15px;height:15px")}</span></div>'
            f'<div class="ct"><span class="pour"></span>{spin("rgba(255,230,190,.35)", "#FFC970", 13)}<span class="grow ell">สูตรต้มยำกุ้งน้ำข้น</span></div>'
            f'<div class="ct">{fav("R", "#3F5FA8")}<span class="grow ell">จองตั๋วรถไฟ กรุงเทพฯ–หัวหิน</span></div>'
            f'<span class="lg" style="background:#7FB0F0"></span>'
            f'<div class="ct">{fav("V", "#6A4C93")}<span class="grow ell">Vec in std::vec — Rust</span></div>')
    body = f"""<div class="win"><div class="row"><span class="mark">{icon("app", "width:18px;height:18px")}</span>
<span class="btn tb">{icon('side', 'width:18px;height:18px')}</span><span class="btn tb">{icon('back', 'width:18px;height:18px')}</span><span class="btn tb">{icon('reload', 'width:18px;height:18px')}</span>
{tabs}<span class="btn tb">{icon('plus', 'width:18px;height:18px')}</span><span class="cnt">7</span><span class="grow"></span>
<span class="btn tb">{icon('dl', 'width:18px;height:18px')}</span><span class="btn tb">{icon('menu', 'width:18px;height:18px')}</span>{caps(44, '#FFF1DC')}</div>
<div class="content" style="flex:1;min-height:0">{PAGE}</div></div>"""
    return page_html("9 · Fusion: compact", FUSION_CSS + CP_CSS, body)



TOP_CSS = """
.strip { height: 54px; flex: none; background: #F6ECDF; border-bottom: 1px solid #E2D2BC; display: flex; align-items: center; gap: 6px; padding: 0 12px; }
.gl { display: flex; align-items: center; gap: 4px; padding-bottom: 2px; }
.gp { height: 26px; padding: 0 12px; border-radius: 13px; color: #fff; display: flex; align-items: center; font-size: 13px; margin-right: 4px; flex: none; }
.ht { position: relative; height: 40px; width: 228px; flex: 0 1 228px; min-width: 90px; display: flex; align-items: center; gap: 9px; padding: 0 8px 0 12px; border-radius: 8px; font-size: 13.5px; color: #3A2C1E; overflow: hidden; }
.ht > * { position: relative; }
.ht .ln { position: absolute; left: 0; right: -4px; bottom: 0; height: 4px; }
.ht .dt { position: absolute; left: 16px; bottom: -4px; width: 12px; height: 12px; border-radius: 6px; background: #F6ECDF; border: 3px solid; }
.ht.on { background: #fff; border: 1px solid #E2D2BC; color: #21170D; }
.ht .pour { position: absolute; left: 0; top: 0; bottom: 0; width: 64%; background: rgba(214,140,30,.16); }
.ht .x { color: #6E5A44; }
.addt { height: 38px; padding: 0 12px; border-radius: 8px; border: 1px dashed #CDB797; display: flex; align-items: center; gap: 6px; color: #4A3826; font-size: 13.5px; flex: none; }
.upd { position: absolute; left: 0; right: 0; bottom: 0; height: 56px; display: flex; align-items: center; gap: 14px; padding: 0 16px; background: #10305A; color: #fff; font-size: 14px; }
.upd small { color: #C3D1E4; font-size: 12px; margin-left: 8px; }
.upd .pb { height: 36px; padding: 0 18px; border-radius: 6px; background: #fff; color: #10305A; display: flex; align-items: center; }
.upd .gb { height: 36px; padding: 0 14px; border-radius: 6px; color: #DCE5F1; display: flex; align-items: center; border: 1px solid #3A5A84; }
"""


def m_head():
    pill = (f'<div class="pill"><span class="safe">{icon("lock", "width:13px;height:13px")}ปลอดภัย</span>'
            f'<span class="site">travel.example<small>คู่มือเที่ยวตลาดน้ำอัมพวา</small></span>'
            f'<span class="btn tb" style="width:30px;height:30px">{icon("search", "width:16px;height:16px")}</span></div>')

    def ht(letter, col, title, line, on=False, loading=False):
        lead = spin("#E9DCC9", "#B4680F", 15) if loading else fav(letter, col, 18)
        pour = '<span class="pour"></span>' if loading else ""
        fill = f"background:{line};" if on else ""
        x = f'<span class="x">{icon("close", "width:15px;height:15px")}</span>' if on else ""
        return (f'<div class="ht{" on" if on else ""}">{pour}<span class="ln" style="background:{line}"></span>'
                f'<span class="dt" style="border-color:{line};{fill}"></span>{lead}<span class="grow ell">{title}</span>{x}</div>')
    g1 = ('<div class="gl"><span class="gp" style="background:#1F7A35">ทริป</span>' +
          ht("T", "#A65A0B", "คู่มือเที่ยวตลาดน้ำอัมพวา", "#1F7A35", on=True) +
          ht("S", "#2E7D4F", "สูตรต้มยำกุ้งน้ำข้น", "#1F7A35", loading=True) +
          ht("R", "#3F5FA8", "จองตั๋วรถไฟ กรุงเทพฯ–หัวหิน", "#1F7A35") + "</div>")
    g2 = ('<div class="gl"><span class="gp" style="background:#1F5FAE">งาน</span>' +
          ht("V", "#6A4C93", "Vec in std::vec — Rust", "#1F5FAE") + "</div>")
    strip = (f'<div class="strip">{g1}{g2}<span class="addt">{icon("plus", "width:17px;height:17px")}แท็บใหม่</span>'
             f'<span class="grow"></span>{tab_switch("top")}</div>')
    upd = ('<div class="upd">' + icon("up", "width:20px;height:20px") +
           '<span class="grow">มีรุ่นใหม่ 0.4.0 พร้อมติดตั้ง<small>ปิดแล้วเปิดใหม่เพื่ออัปเดต · Restart to update</small></span>'
           '<span class="pb">อัปเดตเลย</span><span class="gb">ภายหลัง</span></div>')
    body = f"""<div class="win">{fusion_top(pill)}
<div class="body">{fusion_rail()}<div style="flex:1;min-width:0;display:flex;flex-direction:column">{strip}
<div class="content" style="flex:1;min-height:0">{PAGE}{upd}</div></div></div></div>"""
    return page_html("7 · Fusion: tabs on top", FUSION_CSS + TOP_CSS, body)


MOCKUPS = [
    ("1-resin", m1), ("2-transit", m2), ("3-official-thai", m3), ("4-lacquer", m4), ("5-fluent", m5),
    ("6-fusion-side-tabs", m6), ("7-fusion-top-tabs", m_head), ("8-fusion-newtab", m7), ("9-fusion-compact", m8),
]


def write_html():
    names = {n for n, _ in MOCKUPS}
    for old in HERE.glob("[0-9]-*.*"):
        if old.stem not in names:  # a mockup that no longer exists
            old.unlink()
    for name, fn in MOCKUPS:
        (HERE / f"{name}.html").write_text(fn(), encoding="utf-8", newline="\n")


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

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(ROOT)))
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


def write_index():
    def embed(m):
        data = base64.b64encode((HERE / m.group(2)).read_bytes()).decode()
        return f'{m.group(1)}="data:image/png;base64,{data}"'
    src = (HERE / "index.src.html").read_text(encoding="utf-8")
    out = re.sub(r'(src)="([^"]+\.png)"', embed, src)
    (HERE / "index.html").write_text(out, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    write_html()
    if "--png" in sys.argv:
        render_png()
    write_index()
