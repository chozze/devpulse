#!/bin/sh
# Builds DevPulse for Windows from WSL and installs it to %LOCALAPPDATA%\Programs\DevPulse.
# Needs: rustup with the x86_64-pc-windows-msvc target, and the Windows SDK/CRT libraries
# unpacked by `xwin splat --output ~/.xwin` (see .cargo/config.toml).
set -e
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release

win_local=$(wslpath "$(cmd.exe /c echo %LOCALAPPDATA% 2>/dev/null | tr -d '\r')")
dest="$win_local/Programs/DevPulse"
mkdir -p "$dest"
taskkill.exe /IM DevPulse.exe /F >/dev/null 2>&1 || true
sleep 1
cp target/x86_64-pc-windows-msvc/release/devpulse-windows.exe "$dest/DevPulse.exe"
cp LICENSE-devpulse "$dest/LICENSE.txt"
powershell.exe -NoProfile -Command "\$s = (New-Object -ComObject WScript.Shell).CreateShortcut(\"\$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs\\DevPulse.lnk\"); \$s.TargetPath = \"\$env:LOCALAPPDATA\\Programs\\DevPulse\\DevPulse.exe\"; \$s.Save()"
powershell.exe -NoProfile -Command "Start-Process -FilePath \"\$env:LOCALAPPDATA\\Programs\\DevPulse\\DevPulse.exe\""
echo "Installed to $dest and started."
