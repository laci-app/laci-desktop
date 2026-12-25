"""Makes every icon of Laci from one drawing: python desain/logo.py (needs Pillow and Edge)."""
import os, subprocess, tempfile
from PIL import Image
HERE = os.path.dirname(os.path.abspath(__file__)); ICONS = os.path.join(HERE, '..', 'ui', 'icons')
EDGE = r'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
DRAWER = 'M14 32h36a4 4 0 0 1 4 4v13a5 5 0 0 1-5 5H15a5 5 0 0 1-5-5V36a4 4 0 0 1 4-4zm8.5 6a1.5 1.5 0 0 0-1.5 1.6a11 9.5 0 0 0 22 0a1.5 1.5 0 0 0-1.5-1.6z'
GRAY, SHEET, BLUE = '#a3a3a3', '#72aef8', '#0b63ce'
# No tile behind it: these colors work on a white and on a dark taskbar. The smile is white on both.
LOGO = ('<g transform="translate(32 32) scale(1.4) translate(-32 -32.5)">'
    f'<path fill="{GRAY}" d="M22 11h20a3 3 0 0 1 3 3v2H19v-2a3 3 0 0 1 3-3z"/>'
    f'<path fill="{SHEET}" d="M18 19h28a3 3 0 0 1 3 3v7H15v-7a3 3 0 0 1 3-3z"/>'
    f'<path fill="#fff" d="M20 36h24v14H20z"/><path fill="{BLUE}" fill-rule="evenodd" d="{DRAWER}"/></g>')
# Up to 24 pixels: one sheet instead of two, and everything larger.
SMALL = (f'<path fill="{SHEET}" d="M12 5h40a4 4 0 0 1 4 4v13H8V9a4 4 0 0 1 4-4z"/>'
    f'<path fill="{BLUE}" d="M6 26h52a5 5 0 0 1 5 5v22a7 7 0 0 1-7 7H8a7 7 0 0 1-7-7V31a5 5 0 0 1 5-5z"/>'
    '<path fill="#fff" d="M17 35h30a15 15 0 0 1-30 0z"/>')
def svg(body): return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">{body}</svg>'
def draw(body):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as t:
        open(t + '/a.html', 'w').write('<style>body{margin:0}svg{display:block;width:1024px;height:1024px}</style>' + svg(body))
        subprocess.run([EDGE, '--headless=new', '--disable-gpu', '--user-data-dir=' + t + '/p', '--window-size=1200,1200', '--default-background-color=00000000',
                        '--screenshot=' + t + '/a.png', 'file:///' + t.replace('\\', '/') + '/a.html'], check=True, capture_output=True, timeout=60)
        return Image.open(t + '/a.png').convert('RGBA').crop((0, 0, 1024, 1024))
if __name__ == '__main__':
    open(os.path.join(HERE, 'logo.svg'), 'w', newline='\n').write(svg(LOGO) + '\n')
    big, small = draw(LOGO), draw(SMALL)
    sizes = [(small if n <= 24 else big).resize((n, n), Image.LANCZOS) for n in (16, 24, 32, 48, 64, 128, 256)]
    sizes[-1].save(os.path.join(ICONS, 'app.png'), optimize=True)
    sizes[-1].save(os.path.join(ICONS, 'app.ico'), sizes=[i.size for i in sizes], append_images=sizes[:-1])
