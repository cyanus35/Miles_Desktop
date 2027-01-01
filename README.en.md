<img src="assets/icon.png" width="96" alt="Miles Desktop">

# Miles Desktop

[한국어](README.md) · [Download](../../releases/latest) · [Changelog](CHANGELOG.md)

Miles Desktop is a small remote desktop app for getting from one of your own devices to another.
Use the PC in the other room from your laptop, or drive a Windows machine from your Mac.

The same app works in both directions. You can share this device so your other devices can connect to it, or connect out to one of them.
It only sends what you actually need: the screen and sound, keyboard, mouse and text clipboard. Keeping it to that is what keeps it light.

<img src="docs/images/main-en.jpg" alt="An office PC's screen open in a window on a laptop">

- Runs on Windows 10/11 and macOS (Intel and Apple silicon), in any combination: Windows to Windows, Mac to Mac, or across.
- Only the parts of the screen that change are sent, so an idle screen costs almost nothing.
- Every connection is encrypted with an access key.
- Available in English, 한국어, 中文, 日本語, Русский, Español, Deutsch and Français.

| | Windows | macOS |
|---|---|---|
| Connect to a device | ✓ | ✓ |
| Share this device | ✓ | ✓ (macOS 12.3 or later) |
| Send this device's sound | ✓ | ✓ (macOS 13 or later) |

## Download

Grab the files from the [Releases](../../releases/latest) page.

- **setup.exe**: the Windows installer. Most people want this one.
- **portable.zip**: unzip and run, no installation.
- **macOS**: there's no prebuilt app yet, so you build it from source. See [macOS](#macos) below.

The app isn't code-signed, so Windows may show "Windows protected your PC" the first time. Click **More info → Run anyway**.

## Before you start: Tailscale

Your devices need to be able to reach each other. The easiest way is [Tailscale](https://tailscale.com/download), a free VPN.
Install it on each device and sign in with the same account. Your devices can then reach each other from anywhere, with no router setup, and they show up in Miles Desktop's device list on their own.

If you only use it inside one home or office network, you can skip Tailscale and connect by IP address.

## Windows

### Installer

Run setup.exe and follow along. You'll be asked about these options:

- **Let other devices control this PC** (on by default): starts sharing when you sign in, and adds a firewall rule that only lets in connections from Tailscale and your local network. Turn it off if this PC will only connect out.
- **Do not sleep while plugged in**: keeps the PC awake while you use it remotely.
- **Install a virtual monitor driver**: for PCs that never have a monitor connected. You don't need it if the monitor is just switched off. See [Using a PC without a monitor](#using-a-pc-without-a-monitor) below.

The first install creates an access key. You'll find it, with a copy button, on the **Share this device** tab.
That's also where you can see who is connected and how well the picture is getting through.

<img src="docs/images/share-en.png" width="760" alt="The Share this device tab, with the connected device and the connection info">

To update, just run the newer setup.exe. Your access key and settings stay put.
To remove the app, go to **Settings → Apps → Installed apps** and uninstall Miles Desktop.

### Portable

Unzip it anywhere and run `Miles_Desktop.exe`. Connecting to other devices works right away.
To share this PC, turn on the **Share this device** switch. Windows asks for admin rights once, and then sharing starts.

The portable version doesn't start on its own when you sign in. If you want that, use the installer, or run `install-autostart.ps1` from the same folder in an admin PowerShell.
Don't run the installed and the portable version on the same PC.

### Settings worth changing on the shared PC

The Windows lock screen and UAC prompts can't be seen or controlled by remote tools.
If the PC locks while you're away, someone has to unlock it in person, so on the PC you share it's worth doing this:

- In **Settings → Accounts → Sign-in options**, set "If you've been away, when should Windows require you to sign in again?" to **Never**, and turn off Dynamic lock
- Turn off the screen saver, or untick "On resume, display logon screen"
- Avoid pressing Win+L during a remote session

After a restart, nobody can connect until someone signs in. If you need the PC reachable right after a reboot, Sysinternals Autologon can sign in automatically.
Just keep in mind that anyone sitting at the PC can then use it.

## macOS

There's no prebuilt Mac app yet, so build it in Terminal. The first build takes a few minutes.

```bash
git clone https://github.com/cyanus35/Miles_Desktop.git
cd Miles_Desktop
bash build-mac.sh
```

If the Xcode command line tools are missing, macOS offers to install them. Run the same command again afterwards. If Rust is missing, the script installs it for you.
When it's done, you'll have `~/Applications/Miles Desktop.app`, and it opens right away. It works just like it does on Windows.

<img src="docs/images/mac-en.jpg" alt="Another Mac's screen open in a window on a Mac">

To share your Mac, turn on the **Share this device** switch and allow the two permissions macOS asks for:

- **System Settings → Privacy & Security → Screen & System Audio Recording**
- **System Settings → Privacy & Security → Accessibility**

After granting them, restart sharing once from Terminal:

```bash
launchctl kickstart -k gui/$(id -u)/local.milesdesktop.host
```

Rebuilding the app sometimes resets these permissions. If that happens, remove the old entries in System Settings and allow them again.

## Connecting

1. On the **Connect to a device** tab, click **Connect** next to the device you want. If it's not in the list, enter its address at the bottom.
2. The first time, enter the other device's access key. Save it and you won't be asked again.
3. The remote screen opens in its own window.

<img src="docs/images/connect-en.png" width="760" alt="The Connect to a device tab, with your devices and the open connection">

Only one person can control a device at a time. If someone is already using it, you wait, and you're connected automatically once they're done.
A device that's being controlled can't connect out at the same time. Two devices controlling each other would show screens inside screens forever.

If the connection drops for a moment, the remote window reconnects on its own.

### Shortcuts

In the remote window, hold **Ctrl + Alt + Win** on Windows or **Control + Option + Command** on a Mac, then press:

- **F**: full screen
- **M**: next monitor (when the other PC has more than one)
- **S**: mute or unmute the sound
- **Q**: close the remote window

### Using Windows from a Mac

Keys are sent by their position on the keyboard, so whatever input source your Mac uses, the Windows side behaves normally. The keys map like this:

| Mac | Windows |
|---|---|
| Control | Ctrl (copy and paste with Control+C / Control+V) |
| Option | Alt |
| Left Command + another key | Win + that key (Command on its own is ignored) |
| Right Command | Korean/English toggle |
| Control + Esc | Start menu |
| Fn + arrow keys | Home / End / Page Up / Page Down |

Shortcuts the Mac grabs first, like Command+Tab and Command+Space, don't reach Windows.
If you'd rather copy and paste with Command+C and Command+V, put `command_key = ctrl` in `client.conf`.

### Using a Mac from Windows

Just use the Windows shortcuts you already know. Press Ctrl+C, for example, and the Mac gets Command+C. The keys map like this:

| Windows | Mac |
|---|---|
| Ctrl + another key | Command + that key (copy and paste with Ctrl+C / Ctrl+V as usual) |
| Ctrl + Left / Right / Backspace / Delete | Move or delete word by word |
| Ctrl + Home / End | Start / end of the text |
| Ctrl + Y | Redo (Shift+Command+Z) |
| Ctrl + Tab | Next tab (Control+Tab) |
| Alt + Tab | Switch apps (Command+Tab) |
| Alt | Option |
| Win | Command |
| Right Ctrl | Control |
| Korean/English key | Control+Space (previous input source) |

In a terminal, Ctrl+C stops the running command, so it stays as it is there. Copy with Ctrl+Shift+C and paste with Ctrl+V instead.
Terminals built into a code editor aren't recognized. To stop a command there, press the right Ctrl with C.

If you'd rather have every key sent as it is (Ctrl as Control), put `windows_shortcuts = false` in `Miles_Desktop_Host.conf` on the Mac.

### Using Windows from Windows

While the remote window is in front, keys like Win, Alt+Tab and Alt+F4 go to the other PC. Ctrl+Alt+Del always stays on your own PC.

### Sound

Whatever plays on the other device also plays on the one you're using. There's nothing to turn on, as long as both devices run 0.6.0 or later.
If you don't want it, mute it with the **S** shortcut above. To always start muted, put `audio = false` in `client.conf`.

The microphone is never sent.

### Clipboard

Text can be copied and pasted in both directions. Text you copy locally is passed to the other side when you click into the remote window.

### Automatic resolution

If the other device has a bigger screen than the one you're using, its resolution is lowered to match yours while you're connected.
You're no longer looking at a large screen squeezed into a small one, so text is bigger and sharper. A few seconds after you disconnect, the original resolution comes back.

There's nothing to turn on, as long as both devices run 0.7.2 or later. If the other screen is smaller, or has no resolution that fits, nothing changes.
Rather keep the resolution as it is? Click the gear button at the top right of the dashboard and turn off **Choose the best resolution automatically**. Turning it off on either device is enough.

### Using a PC without a monitor

If the computer you share has its monitor switched off, just connect as usual.

A computer that never has a monitor connected can use a virtual one. Connect and wait a few seconds: the virtual monitor is turned on, and that's what you see. It goes away when you disconnect.

- **Windows**: tick **Install a virtual monitor driver** when you run setup.exe. If the app is already installed, just run setup.exe again. The first time, Windows asks whether to install this device software; click **Install**. This isn't available in the portable version or on ARM PCs.
- **Mac**: nothing to install. It's meant for Macs that run without a screen, such as a Mac mini. A MacBook goes to sleep when you close the lid, so leave it open.

If a Windows PC still shows no picture once its monitor is off, try the virtual monitor driver there too.

### If the text looks small

The remote screen is scaled down to fit the window. If text feels small, go full screen, or raise **Settings → System → Display → Scale** on the remote Windows PC to 150% or more. Raising the scale helps the most.

## Settings

The defaults work fine for most people, but you can tune things in the config files.

**Sharing side: `Miles_Desktop_Host.conf`**, in the install folder on Windows or `~/Library/Application Support/Miles_Desktop` on a Mac.

| Setting | Default | What it does |
|---|---|---|
| `listen` | `0.0.0.0:47800` | Address and port to accept connections on |
| `key` | generated | The access key. Make a new one with `Miles_Desktop_Host --new-key` |
| `max_fps` | `60` | Frame rate limit |
| `bitrate_kbps` | `20000` | Highest picture quality. On a slow connection it goes lower on its own |
| `downscale` | `auto` | Shrinking the picture. On a Mac, `auto` goes down to the size of the other device's monitor; on Windows it halves screens of 4K or larger. `off` never shrinks it |
| `audio` | `true` | Send this device's sound |
| `audio_kbps` | `128` | Sound quality |
| `clipboard` | `true` | Clipboard sync |
| `windows_shortcuts` | `true` | (Mac) turn shortcuts like Ctrl+C from a Windows PC into the Mac's own |

Changes take effect when sharing restarts. Signing out and back in also works.

**Remote window: `client.conf`** is optional. Create it in `%APPDATA%\Miles_Desktop` on Windows or `~/.config/miles_desktop` on a Mac.

| Setting | Default | What it does |
|---|---|---|
| `command_key` | `win` | (Mac) send Command as `win` or `ctrl` |
| `right_command_hangul` | `true` | (Mac) right Command toggles Korean/English |
| `capture_system_keys` | `true` | (Windows) send Win, Alt+Tab and similar keys to the other PC |
| `scroll_speed` | `1.0` | Scroll speed |
| `audio` | `true` | Play the other device's sound. `false` starts muted |
| `auto_resolution` | `true` | Match the other screen's resolution to this device. If it's turned off in the dashboard, `true` here has no effect |
| `fullscreen` | `false` | Start in full screen |

## Troubleshooting

- **Connection refused**: check that sharing is on at the other end, and that the address and port are right.
- **Timed out**: make sure Tailscale is running on both devices. With the portable version, Windows Firewall may be blocking it.
- **Authentication failed**: double-check the access key. After five wrong tries in a row, connections are blocked for a minute.
- **Black or frozen screen**: the other PC is probably locked, or showing a UAC prompt. If the window title says it has no monitor on, see [Using a PC without a monitor](#using-a-pc-without-a-monitor).
- **The picture keeps freezing for a moment**: usually Wi-Fi dropping out briefly. Connecting even one of the two devices to the router with a cable helps a lot. The sharing log shows how much time was lost this way: look for `회선 멈춤` at the end of the `영상:` lines.
- **Typing doesn't work in some windows**: those windows run as administrator. Using the installer on the shared PC fixes this.
- **No sound**: if the window title says "Muted", press the **S** shortcut. Also check that both devices run 0.6.0 or later, and that a Mac sending sound is on macOS 13 or later.
- **"No route to host" on a Mac**: allow Miles Desktop under **System Settings → Privacy & Security → Local Network**.
- **The remote window closes right away**: the reason shows up in the dashboard's activity list.

You can open the sharing log from the dashboard's **Log** button.

## Building

You'll need Rust and NASM (`winget install NASM.NASM`). It builds without NASM, but video encoding gets noticeably slower.

```powershell
cargo build --release -p miles-panel -p miles-host -p miles-client
cargo test --workspace
```

`packaging\build-release.ps1` builds the installer and the portable zip (it needs [Inno Setup 6](https://jrsoftware.org/isinfo.php)). The release steps are in [docs/RELEASING.md](docs/RELEASING.md).

The folders:

- `common`: protocol, encryption, config files
- `host`: the sharing side, which sends the screen and sound and takes input
- `client`: the remote window
- `panel`: the dashboard
- `packaging`: Windows installer and release script

## License

MIT. See [LICENSE](LICENSE). Licenses for the open source libraries it uses are in [THIRD-PARTY.txt](THIRD-PARTY.txt).
