#!/bin/bash
# ==============================================================================
# Uninstall-Equaform-Plugins.command
# Complete uninstallation of Equaform-8 (Standalone App, HAL Driver, DAW Plugins)
# ==============================================================================

set -euo pipefail

echo "============================================================"
echo " Equaform-8 Complete Uninstaller"
echo "============================================================"
echo ""
echo "This script will remove:"
echo "  - Standalone app (/Applications/Equaform-8.app)"
echo "  - CoreAudio HAL virtual driver (Equaform.driver)"
echo "  - AUv2 / VST3 / CLAP plugins (system & user)"
echo "  - System presets and package receipts"
echo "Administrator privileges are required."
echo ""

sudo -v || { echo "Authentication failed. Exiting."; exit 1; }

echo "Stopping Equaform-8 if running..."
if pgrep -x "Equaform-8" >/dev/null 2>&1; then
    pkill -x "Equaform-8" 2>/dev/null || true
    for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
        pgrep -x "Equaform-8" >/dev/null 2>&1 || break
        sleep 0.2
    done
    pkill -9 -x "Equaform-8" 2>/dev/null || true
fi

echo "Removing standalone application..."
sudo rm -rf "/Applications/Equaform-8.app"
sudo rm -rf "/Applications/RomuEq.app"

echo "Removing CoreAudio HAL virtual driver..."
driver_present=0
if [ -d "/Library/Audio/Plug-Ins/HAL/Equaform.driver" ] || [ -d "/Library/Audio/Plug-Ins/HAL/RomuEq.driver" ]; then
    driver_present=1
fi
sudo rm -rf "/Library/Audio/Plug-Ins/HAL/Equaform.driver"
sudo rm -rf "/Library/Audio/Plug-Ins/HAL/RomuEq.driver"
if [ "$driver_present" -eq 1 ]; then
    echo "Restarting CoreAudio (a brief click on audio interfaces is normal)..."
    sudo launchctl kickstart -k system/com.apple.audio.coreaudiod 2>/dev/null || sudo killall coreaudiod 2>/dev/null || true
fi

echo "Removing system-wide plugins..."
for dir in \
    "/Library/Audio/Plug-Ins/Components" \
    "/Library/Audio/Plug-Ins/VST3" \
    "/Library/Audio/Plug-Ins/CLAP"; do
    sudo rm -rf "${dir}/Equaform-8."* "${dir}/RomuEq."* 2>/dev/null || true
done
sudo rm -rf "/Library/Application Support/Equaform"

echo "Removing user-level plugins if present..."
for dir in \
    "${HOME}/Library/Audio/Plug-Ins/Components" \
    "${HOME}/Library/Audio/Plug-Ins/VST3" \
    "${HOME}/Library/Audio/Plug-Ins/CLAP"; do
    rm -rf "${dir}/Equaform-8."* "${dir}/RomuEq."* 2>/dev/null || true
done

echo "Forgetting package receipts..."
for pkg in core standalone au vst3 clap; do
    sudo pkgutil --forget "com.equaform.audio.equalizer.pkg.${pkg}" 2>/dev/null || true
done
sudo pkgutil --forget "com.equaform.audio.driver.pkg" 2>/dev/null || true

echo "Resetting macOS Microphone permission..."
tccutil reset Microphone "com.equaform.audio.equalizer.app" 2>/dev/null || true

echo "Refreshing CoreAudio registration..."
for dir in \
    "/Library/Audio/Plug-Ins/Components" \
    "/Library/Audio/Plug-Ins/VST3" \
    "/Library/Audio/Plug-Ins/CLAP"; do
    if [ -d "$dir" ]; then
        sudo touch "$dir" 2>/dev/null || true
    fi
done
sudo killall -9 AudioComponentRegistrar 2>/dev/null || true

echo ""
read -r -p "Also remove personal presets & app state (~/.equaform)? [y/N] " answer
case "$answer" in
    [yY]|[yY][eE][sS])
        rm -rf "${HOME}/.equaform"
        rm -rf "${HOME}/Library/Caches/com.equaform."*
        rm -rf "${HOME}/Library/Preferences/com.equaform."*
        echo "Personal presets and app state removed."
        ;;
    *)
        echo "Note: Your personal presets in ~/.equaform/presets/ were kept safe."
        ;;
esac

echo ""
echo "Equaform-8 has been completely uninstalled."
echo ""
read -r -p "Press [Enter] to exit..."
exit 0
