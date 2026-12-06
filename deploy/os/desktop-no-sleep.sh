#!/usr/bin/env sh
# Desktop environments run their own power daemon that will suspend the machine
# even after logind has been told not to. Run this once as the desktop user.
# Safe to run on a machine with no desktop at all.
set -eu

found=0

if command -v xfconf-query >/dev/null 2>&1; then
    found=1
    echo "xfce: disabling sleep and lid actions"
    for key in inactivity-on-ac inactivity-on-battery lid-action-on-ac lid-action-on-battery; do
        xfconf-query -c xfce4-power-manager -p "/xfce4-power-manager/$key" -n -t int -s 0 2>/dev/null || true
    done
fi

if command -v gsettings >/dev/null 2>&1 && gsettings list-schemas 2>/dev/null | grep -q org.gnome.settings-daemon.plugins.power; then
    found=1
    echo "gnome: disabling idle suspend"
    gsettings set org.gnome.settings-daemon.plugins.power sleep-inactive-ac-type nothing || true
    gsettings set org.gnome.settings-daemon.plugins.power sleep-inactive-battery-type nothing || true
    gsettings set org.gnome.settings-daemon.plugins.power power-button-action nothing || true
fi

if command -v kwriteconfig6 >/dev/null 2>&1; then
    found=1
    echo "kde: set Power Management profiles to 'Do nothing' in System Settings"
    echo "     (powerdevil keeps these per-profile; the mask below is the reliable fix)"
fi

[ "$found" = 0 ] && echo "no desktop power daemon found, nothing to configure"

# The only fix that holds whatever desktop is installed later.
if systemctl is-enabled sleep.target >/dev/null 2>&1; then
    echo
    echo "Sleep targets are still live. Make suspend impossible, desktop or not:"
    echo "  sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target"
fi

# Two things writing one sysfs file is worse than either alone.
for d in power-profiles-daemon tuned; do
    if systemctl is-enabled "$d" >/dev/null 2>&1; then
        echo
        echo "WARNING: $d is enabled and owns energy_performance_preference."
        echo "  It will overwrite cpu-epp.service. Pick one owner:"
        echo "    sudo systemctl mask $d          # keep cpu-epp.service"
        echo "    sudo systemctl disable cpu-epp  # keep $d, then: powerprofilesctl set performance"
    fi
done
