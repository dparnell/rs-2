#!/bin/sh
# WebRS2 (WEB.EXE) and scripts after loading, background images,
# position: fixed, keep-alive and the HTTP cache (docs/BROWSER.md): serves
# tools/webtest with tools/webtest/server.py on the host's port 8472 and
# drives WEB under QEMU in its own run directory (work/webtest2).
#   live1  live.html loaded: clock ticking, the timeout's text, planets from
#          XMLHttpRequest
#   live2  ten seconds later (the clock moved ten ticks)
#   live3  after "Ask the server" (fetch, then a POST), Greet (submit
#          prevented), the select, the caught link, Add one twice, three
#          Right arrows, "hello" typed and the field left, the checkbox
#   bg1    bg.html: tiled body, repeat-x header stripe, cover, an icon
#          placed once, repeat-y, repeat-x; fixed header and footer
#   bg2    Page Down twice: the header and footer stay
#   bg3    F5: the server sees a conditional GET answered 304 and no image
#          requests (they are fresh in the cache)
#   real1  https://example.com/, real2 https://en.wikipedia.org/wiki/OS/2
# The server's log (work/webtest2/server.log) numbers connections: repeated
# numbers are kept connections.
R=$(cd "$(dirname "$0")/../.." && pwd)
D=$R/work/webtest2
rm -rf "$D"; mkdir -p "$D/www"
cp "$R"/tools/webtest/*.html "$R"/tools/webtest/*.js "$R"/tools/webtest/*.json "$D/www/"
python3 -I "$R/tools/webtest/grad.py" "$D/www/grad.png"
python3 -I "$R/tools/webtest/tiles.py" "$D/www"
python3 -I "$R/tools/webtest/server.py" "$D/www" 8472 > "$D/server.log" 2>&1 &
srv=$!
cd "$R"
# Screen positions (1024 x 768, absolute pointer 0..32767; x*32, y*42.67).
click() { printf '{mouse_abs %d %d}{mouse_button 1}{mouse_button 0}{sleep 2}' $(($1 * 32)) $(($2 * 4267 / 100)); }
T="{sleep 20}{shot live1}{sleep 10}{shot live2}"
# Bottom first, as what the clicks show moves what is below them.
T="$T$(click 571 475){sleep 6}$(click 257 354)$(click 697 267)$(click 586 197)$(click 553 178)$(click 553 178)"
T="$T{right}{right}{right}$(click 155 258)hello$(click 300 650)$(click 527 275){sleep 3}{shot live3}"
T="$T{ctrl-l}{sleep 1}http://10.0.2.2:8472/bg.html
{sleep 20}{shot bg1}{pgdn}{pgdn}{sleep 3}{shot bg2}{f5}{sleep 15}{shot bg3}"
T="$T{ctrl-l}{sleep 1}https://example.com/
{sleep 25}{shot real1}{ctrl-l}{sleep 1}https://en.wikipedia.org/wiki/OS/2
{sleep 60}{shot real2}"
RS2_RUN_DIR=$D cargo xtask run --headless --net --timeout 480 --init 'OS2\APPS\WEB.EXE -retry http://10.0.2.2:8472/live.html' \
  --type-at 70 --type "$T" --screenshot "$D/end.png" > "$D/guest.log" 2>&1
kill $srv
cat "$D/server.log"
