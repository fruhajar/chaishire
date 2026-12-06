# Installing EndeavourOS on the T15, for Chaishire

Follow this at the keyboard. Checkboxes are in order; the three marked **decides
later** cannot be changed without reinstalling.

**What you end up with:** EndeavourOS (Arch underneath, `yay` ready), Xfce rather
than KDE, btrfs so snapshots work, SSH so you never open the lid again. Roughly
40 minutes, most of it the installer downloading packages.

**What you need:** a USB stick 4 GB or larger, an ethernet cable if you have one
(the online installer wants network and wired is one less thing to debug), and a
second machine to write the stick from.

---

## 1. Write the stick

- [ ] Download the latest ISO from <https://endeavouros.com/latest-release/>
- [ ] Verify it. Skipping this is how you spend an evening debugging a bad download:
      ```sh
      sha512sum -c EndeavourOS_*.iso.sha512sum
      ```
- [ ] Write it. Replace `sdX` with the stick, and check twice with `lsblk`:
      ```sh
      sudo dd if=EndeavourOS_*.iso of=/dev/sdX bs=4M status=progress oflag=sync
      ```
      Ventoy also works and saves you doing this again for the next ISO.

## 2. BIOS, before anything else

Tap **F1** repeatedly at the Lenovo logo.

- [ ] **Security → Secure Boot → Disabled.** The EndeavourOS ISO is not signed for
      Secure Boot and will not boot with it on.
- [ ] **Config → Storage → Controller Mode → AHCI** (some firmware calls this
      disabling Intel RST or Intel VMD). Leave it on RST and the installer will
      show you a laptop with no disks in it, which is the single most common way
      this install fails. If there is a Windows install you intend to keep, stop:
      switching this breaks its boot until its storage drivers are reconfigured.
- [ ] **Startup → UEFI/Legacy Boot → UEFI Only**
- [ ] Save and exit with **F10**

## 3. Boot the live session

- [ ] Tap **F12** at the logo, pick the USB stick
- [ ] Choose the default entry in the boot menu
- [ ] The Welcome app opens. Plug in ethernet, or use the network icon in the tray
      to join Wi-Fi. Confirm with `ping -c3 archlinux.org` in a terminal
- [ ] In the Welcome app, click **Start the Installer**, then choose **Online**

> Online is not optional for us. The offline installer gives you whatever desktop
> that release ships as its default, which on current releases is KDE Plasma.
> Only the online path lets you choose.

## 4. Installer pages

- [ ] **Language**, then **Location** (click Czechia on the map; it sets timezone
      and locale), then **Keyboard**
- [ ] **Desktop:** select **Xfce**. The exact list shifts between releases, but
      Xfce has been on it continuously. Pick nothing else here
- [ ] **Packages:** uncheck what you will never use on a bot host. Printing support
      and the HP printer stack are the obvious ones. Leave the `linux-lts` kernel
      checkbox **ticked** if you see it: a second known-good kernel costs 150 MB
      and has saved many an unattended machine
- [ ] **Partitions → Erase disk** (**decides later**)
  - [ ] File system: **Btrfs**. The update rhythm in `laptop-os.md` assumes
        snapshots, and ext4 cannot do them
  - [ ] Swap: **No swap**. You add zram in step 6, which is better for this
        workload than a swap partition and makes hibernation impossible, which is
        what we want anyway
  - [ ] Encryption (**decides later**): see the note at the bottom. The simple
        answer is leave it off
- [ ] **Users**
  - [ ] Hostname: `chaishire`
  - [ ] Tick **log in automatically without asking for the password** only if you
        accept that opening the lid is full access. For a machine in a flat that
        is usually the right trade
  - [ ] Use the same password for the administrator account: fine, you will be
        using SSH keys shortly
- [ ] **Summary:** read it. Confirm the target disk is the one you meant
- [ ] **Install**, then reboot and pull the stick out

## 5. First boot

```sh
# EndeavourOS ships its own update wrapper; it refreshes mirrors too
eos-update --yay

# Get in from your other machine and stop using this keyboard
sudo pacman -S --needed openssh
sudo systemctl enable --now sshd
ip addr show | grep 'inet '          # note the address
```

Then from your main machine:

```sh
ssh-copy-id you@192.168.x.x
ssh you@192.168.x.x
```

- [ ] Once keys work, turn off password logins: in `/etc/ssh/sshd_config` set
      `PasswordAuthentication no`, then `sudo systemctl restart sshd`
- [ ] Everything from here can be done over SSH with the lid shut

## 6. zram instead of swap

```sh
sudo pacman -S --needed zram-generator
sudo tee /etc/systemd/zram-generator.conf >/dev/null <<'CONF'
[zram0]
zram-size = min(ram / 2, 4096)
compression-algorithm = zstd
CONF
sudo systemctl daemon-reload
sudo systemctl start /dev/zram0
zramctl                              # should show one device
```

## 7. Hand off

The machine is now a clean Arch box with a small desktop. Continue with:

1. [`laptop-os.md`](laptop-os.md) for the packages, the no-sleep and CPU settings,
   and the btrfs detail that must be done **before** the first model download
2. [`../README.md`](../README.md) for signal-cli linking, the model, and the
   services

Do them in that order. `laptop-os.md` step 4 (`chattr +C` on the model cache)
applies only if the install really landed on btrfs, and is pointless once
llama.cpp has already written a 2.7 GB file.

---

## The encryption decision

An always-on bot should survive a power cut without a human. Full-disk encryption
means it instead sits at a passphrase prompt until someone opens the lid, which
for this machine is a real availability cost.

- **Simple:** no encryption. The laptop lives at home, and anyone with physical
  access gets your Signal device identity in `~/.local/share/signal-cli`. That
  directory is the thing worth protecting here, not the OS.
- **Better, more work:** tick encryption during install, then enroll the TPM 2.0
  afterwards so it unlocks unattended:
  ```sh
  sudo systemd-cryptenroll --tpm2-device=auto /dev/nvme0n1p2
  ```
  Be clear about what this buys: it protects the disk if the drive is pulled, not
  the laptop if the laptop is taken, because the TPM will happily unlock for a
  thief who boots it. Adding `--tpm2-with-pin` fixes that and reintroduces the
  unattended-reboot problem.

I would take the simple option for a machine that never leaves the flat, and the
TPM option if it ever travels.

## When it goes wrong

| Symptom | Cause |
|---|---|
| Installer shows no disks | Controller Mode still on Intel RST / VMD. Back to step 2 |
| Stick does not appear in F12 | Secure Boot still on, or the ISO was written to a partition instead of the raw device |
| "failed to run pacman" or "failed to run pacstrap" | See the section below; both are wrapper messages, never the cause |
| No Wi-Fi in the live session | Tiger Lake wireless needs `linux-firmware`, which the ISO has; if it is still dead, use ethernet and sort it out after install |
| Black screen after first reboot | Pick the `linux-lts` entry in the boot menu, which is why you ticked that box |

## "failed to run pacman" / "failed to run pacstrap"

Calamares says these whenever pacman or pacstrap exits non-zero, so the real error
is in their output rather than in the dialog. Read it:

```sh
grep -niE "pacstrap|target not found|^error|signature|404|No space|retrieving" /var/log/Calamares.log | tail -60
```

**First, check the ISO age:** `grep BUILD_ID /etc/os-release`. EndeavourOS releases
a few ISOs a year, so the current one is often months behind the repos on its own
(2026.08.15 "Titan Nova" was still the newest in late November 2026). Only
re-download if a newer ISO actually exists; otherwise the age is handled by
refreshing the keyring and databases below.

**The one-pass fix for a current-but-aged ISO.** Keys rotate, mirrors drift and the
live clock can be wrong; this covers all of it. Run it in the live session, then
relaunch the installer from the Welcome app:

```sh
sudo timedatectl set-ntp true
sudo pacman -Syy
sudo pacman -S --noconfirm archlinux-keyring endeavouros-keyring
sudo reflector --country Czechia,Germany,Austria,Poland --protocol https --latest 20 --sort rate --save /etc/pacman.d/mirrorlist
sudo eos-rankmirrors --notui
sudo pacman -Syy
```

If that `archlinux-keyring` install is itself what fails, signatures are the
problem and the recovery is `sudo pacman-key --init && sudo pacman-key --populate
archlinux endeavouros`.

**Could a BIOS setting cause this?** Rarely, because the big one (Controller Mode
on Intel RST) fails earlier, at partitioning, with no disks offered. Three others
can reach pacstrap. Ten seconds in the live session rules out all three:

```sh
date                  # wrong year makes every signature invalid
ip -br link           # only lo means the NIC is disabled in firmware
lsblk                 # NVMe present and the right size
```

- **BIOS clock.** A drained CMOS battery gives a wrong RTC, and before NTP every
  signature looks invalid or expired. Replace the coin cell; correct time also
  matters for Signal later.
- **NIC disabled in firmware.** `Security -> I/O Port Access` can disable Ethernet
  LAN, Wireless LAN and Wireless WAN separately, and ex-corporate ThinkPads often
  ship that way. A disabled NIC does not exist for Linux, and the installer error
  will never hint at it.
- **Hard disk password.** `Security -> Password -> Hard Disk Password`. The drive
  can be visible but not writable, so partitioning looks fine and pacstrap fails
  on first write:
  ```sh
  mount | grep calamares
  sudo touch /tmp/calamares-root-*/writetest && echo writable
  ```

**Keeping Windows on the disk?** Then it is a suspect, and only if you chose
anything other than Erase disk. All three vanish with a full wipe, which is the
right call for a machine whose job is to sit in a corner answering messages.

- **Fast Startup.** Windows 11 hibernates rather than shutting down, leaving NTFS
  dirty so Calamares cannot mount or resize it; pacstrap then fails on first
  write. From Windows as admin: `powercfg /h off`, then a real shutdown.
- **BitLocker.** Business ThinkPads ship with device encryption on, and a locked
  partition cannot be read or shrunk. Suspend protection or decrypt first.
- **RTC in local time.** Windows writes local time where Linux expects UTC, so you
  land an hour off. Rarely fatal alone, but it compounds with a weak CMOS cell.
  Compare `date` against `sudo hwclock --show`.

Windows is also why the controller sits in RST/VMD mode at all, so keeping it means
you cannot make the step 2 change, and that decision cannot be deferred.

**Same package every time, or a different one?** Same package means repos, mirrors
or keys. A different random package each attempt means hardware: suspect the USB
stick first, then RAM, then the SSD. Corrupted bytes fail signature checks in a way
that reads exactly like a keyring problem.

**To watch it fail live** rather than reading the log afterwards, start the
installer from a terminal in debug mode; pacstrap's output goes to the terminal:

```sh
sudo -E calamares -d
```

Then confirm pacstrap had a target to write to at all:

```sh
mount | grep calamares     # target should be mounted under /tmp/calamares-root-*
lsblk
```

Four causes cover nearly every case. Apply the matching fix in the live session,
then start the installer again from the Welcome app; it redoes the partitioning, so
a half-written disk does not matter.

**Stale keyring on the ISO.** Signs: `signature is unknown trust`, `invalid or
corrupted package`, `key ... could not be looked up remotely`.

```sh
sudo pacman -Sy --noconfirm archlinux-keyring endeavouros-keyring
```

**Mirrors.** Signs: `404`, `failed retrieving file`, timeouts. The Welcome app has
buttons for both mirrorlists, or by hand:

```sh
sudo reflector --country Czechia,Germany,Austria --protocol https --latest 20 --sort rate --save /etc/pacman.d/mirrorlist
sudo eos-rankmirrors --notui
```

**Clock skew.** A wrong clock makes every signature look invalid. Check
`timedatectl status`, then `sudo timedatectl set-ntp true`.

**`target not found: <pkg>`.** The package list references something the repos no
longer carry. Force a full database refresh with `sudo pacman -Syy` and retry; if
it persists, the ISO is too old and needs replacing.

**`No space left on device`.** This is the live session's overlay, not your disk;
cowspace defaults to half of RAM. Reboot the ISO, press `e` at the boot menu and
add `cow_spacesize=4G` to the kernel line.

Escape hatches, chosen by what the log said:

- **Network or mirror trouble:** `archinstall` will hit the same wall, because it
  runs pacstrap too. Fix the network first, ideally with a cable.
- **Package list trouble** (`target not found`, or a conflict between selected
  packages): the official Arch ISO with `archinstall`, Profile → Desktop →
  `Xfce4`. Smaller package set, no netinstall list involved, identical end state.
  The only loss is `yay` being preinstalled:
  ```sh
  sudo pacman -S --needed base-devel git
  git clone https://aur.archlinux.org/paru-bin.git && cd paru-bin && makepkg -si
  ```
- **Anything, and you want it finished tonight:** the **offline** install uses
  neither pacman nor the network, it unsquashfs the system already on the stick.
  It gives KDE on current releases, so you swap the desktop afterwards:
  ```sh
  sudo pacman -S --needed xfce4 xfce4-goodies lightdm lightdm-gtk-greeter
  sudo systemctl disable sddm && sudo systemctl enable lightdm
  sudo pacman -Rns plasma-meta kde-applications-meta   # check the real names first
  ```
  Inelegant, but it cannot fail on a mirror.
