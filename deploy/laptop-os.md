# The laptop OS

Target: ThinkPad T15 Gen 2, always on, lid usually shut, occasionally used in
person with a keyboard and screen. Not a mini-PC, so a small desktop earns its
keep; the fan is the thing to protect, not the RAM.

**Verdict: Arch with a minimal desktop.** The two components that must stay
current are packaged there (`extra/llama-cpp`, AUR `signal-cli`), which is the
whole maintenance story for this box.

## Why Arch specifically

Exactly two things on this machine have to move: signal-cli, or Signal
deregisters the account, and llama.cpp, which gains model support weekly.
Everything else should sit still.

| OS | signal-cli | llama.cpp | Verdict |
|---|---|---|---|
| **Arch family** | AUR `signal-cli` 0.14.10, `paru -Syu` | `extra/llama-cpp` 1.0.0 | Both fast movers packaged. Recovery moves already familiar: downgrade from cache, `IgnorePkg` |
| Debian 13 | community apt repo, or a tarball you manage | not packaged, build from source | Good if you want the base frozen. `openjdk-25-jdk` is in trixie main, so JRE 25 is not an obstacle |
| NixOS | in nixpkgs | in nixpkgs | The whole appliance in one file with atomic rollback. Only worth it if learning Nix is a goal of its own |
| Ubuntu | snap-flavoured | not packaged | No advantage over either neighbour |

The rolling-release risk that bit the desktop (Qt ABI churn taking out the shell)
barely exists here: the installed surface is a base system, a JRE, llama.cpp,
signal-cli, and one small desktop. Snapshot before each `-Syu` and the worst case
is a five minute rollback.

If package-tracking is unappealing, the alternative is podman quadlets for
signal-cli and llama-server, bind-mounting the socket out. Then the host OS stops
mattering and the quarterly chore becomes `podman pull`.

## Installer ISOs, easiest first

Step-by-step for the recommended option is in
[install-endeavouros.md](install-endeavouros.md).

1. **EndeavourOS** (2026.03.06 "Titan" or newer). Calamares, graphical, no manual
   partitioning. Use the **online** install and pick **Xfce** from the desktop
   list; the offline path gives you KDE Plasma, which is more than this box needs.
   Arch repos underneath, `yay` preinstalled, so `yay -S signal-cli` works on day
   one. This is the shortest road to the recommended setup.
2. **Arch official ISO + `archinstall`** (4.4 ships on the September 2026 ISO, and
   runs automatically on boot). Profile → **Desktop** → `Xfce4`, which also sets
   up LightDM. Leanest result, no third-party repo. The Desktop list also carries
   **Niri**, if you would rather this laptop match your host environment exactly.
3. **CachyOS ISO**. Calamares too, and identical tooling to your host. Its
   advantages are desktop and scheduler tuning that a batch CPU workload does not
   feel, and its extra repos add update surface, so pick it for familiarity rather
   than performance.
4. **Debian 13 netinst** + Xfce in tasksel, if you would rather the base never
   move and are happy building llama.cpp yourself.

## The desktop

**Xfce.** X11, mature, roughly 400-600 MB resident, and its settings panels cover
everything you would want to touch on a laptop without hunting for a config file.
LightDM with autologin is fine on a machine only you can open.

Two notes. Xfce does not drag in `power-profiles-daemon`, which matters for the EPP
setting below. And Xfce's own power manager will suspend the machine even after
logind has been told not to, so run `os/desktop-no-sleep.sh` once.

If you want Wayland instead, `labwc` is the low-fuss choice and `niri` is in the
archinstall list. Avoid GNOME and KDE here: both pull in a power-profiles daemon
that will fight the CPU settings, and neither buys anything on a box whose job is
to sit still.

## Packages

```sh
# Arch family
sudo pacman -S --needed llama-cpp jre-openjdk-headless rustup qrencode btrfs-progs \
                        intel-media-driver thermald
yay -S signal-cli
rustup default stable
sudo systemctl enable --now thermald
```

`jre-openjdk-headless` is enough for signal-cli; skip it entirely if you use the
GraalVM native build from the signal-cli releases page.

## Six settings you must change

These are not tuning. Each one, left at its default, either stops the bot
answering or makes it slow enough that you conclude the laptop cannot do this.
Everything else about the OS can stay as the installer left it.

Copy the three files from `deploy/os/`:

```sh
sudo install -m644 os/10-chaishire-no-sleep.conf /etc/systemd/logind.conf.d/
sudo install -m644 os/99-chaishire.conf /etc/sysctl.d/
sudo install -m644 os/cpu-epp.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now cpu-epp.service
sudo sysctl --system
sudo systemctl restart systemd-logind      # or just reboot
./os/desktop-no-sleep.sh                   # as the desktop user
loginctl enable-linger "$USER"             # services run with nobody logged in
```

1. **Check EPP before you benchmark anything.**
   ```sh
   cat /sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference
   ```
   If it reads `power`, the CPU will sit near 900 MHz and you will conclude the
   laptop is too slow for anything above about 1B. `cpu-epp.service` pins `balance_performance`,
   which keeps turbo available under load without holding clocks up at idle.
   If you later install anything that brings `power-profiles-daemon` or `tuned`,
   it will overwrite this: use `powerprofilesctl set performance` instead and
   disable the unit, rather than having two things fight over one sysfs file.

2. **Never suspend.** `10-chaishire-no-sleep.conf` handles logind,
   `desktop-no-sleep.sh` handles Xfce. For certainty:
   ```sh
   sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
   ```

3. **Keep the weights resident.** `99-chaishire.conf` lowers swappiness. Prefer
   zram over disk swap. That is not enough on its own: swappiness only governs
   anonymous pages, and llama.cpp's weights are clean file-backed page cache,
   which the kernel reclaims whenever something else wants the RAM. So the unit
   locks them:
   ```
   -lm mmap+mlock
   ```
   `--load-mode` replaced the standalone `--mlock`, which current llama.cpp
   rejects. 2.7 GB pinned out of 32 GB; drop it on a smaller machine.

4. **Keep the GGUF off compression, if you are on btrfs.** llama.cpp mmaps the
   weights, so on a zstd-compressed btrfs subvolume every page fault
   decompresses again. Check what you actually have first:
   ```sh
   findmnt -no FSTYPE,SOURCE,OPTIONS -T ~/.cache
   mkdir -p ~/.cache/llama.cpp && chattr +C ~/.cache/llama.cpp
   ```
   `chattr +C` only affects files created afterwards, so do it before the first
   model download.

   `chattr: Operation not supported` means the filesystem has no such flag,
   which on a fresh install means ext4, not btrfs. ext4 has no copy-on-write and
   no transparent compression, so there is nothing to disable: skip this step.
   On btrfs the same error points at `compress-force` in the mount options,
   which overrides per-file nodatacow; change it to `compress=zstd` in
   `/etc/fstab`, remount, and retry.

5. **Back up `~/.local/share/signal-cli`.** That directory is the device identity.
   Lose it and you relink, or on a dedicated account, re-register, which is when
   you discover whether you still control the number. A snapshot on the same disk
   is not a backup.

6. **Leave the MX450 alone.** 2 GB of VRAM holds none of these models usefully.
   Run the desktop on the Iris Xe (`intel-media-driver`), install no NVIDIA driver,
   and the dGPU stays powered down: less heat competing with the cores that are
   actually working.

## About the fan

Sustained generation on four cores will be audible; that is physics, not
configuration. What keeps it reasonable:

- `-t 4` and not `-t 8`. Hyperthreads add heat and no throughput here.
- `-t 3` if you want it quieter, at roughly a quarter less throughput.
- `balance_performance` rather than `performance`.
- `thermald`, so throttling is gradual instead of a cliff.

Short questions in Note to Self are 10-30 second bursts and barely spin it up. An
afternoon of continuous use is a different sound.

## Update rhythm

```sh
sudo btrfs subvolume snapshot -r / /.snapshots/pre-update-$(date +%F)   # or snapper
sudo pacman -Syu && yay -Su
systemctl --user restart llama-server signal-cli chaishire
```

Quarterly, and not optional: **check the signal-cli version**. On 6 March 2026
Signal enforced SPQR and the server unregistered every account on signal-cli
0.14.0 or older. Signal deprecates on roughly a three month window, signal-cli
lags one to two months behind. An account that silently unregisters is the one
failure mode here that costs real work to undo.
