# 변경 내역 / Changelog

## 0.8.0

모니터가 꺼져 있거나 아예 없는 컴퓨터도 원격으로 쓸 수 있게 했습니다.

- 공유하는 컴퓨터에 켜진 모니터가 없으면 가상 모니터를 대신 켜서 화면을 보여 줍니다. 지금까지는 연결은 되는데 화면이 나오지 않았습니다. 모니터를 다시 켜면 원래 화면으로 돌아가고, 연결을 끝내면 가상 모니터도 꺼집니다.
- 윈도우에서는 setup.exe를 실행할 때 "모니터가 꺼져 있거나 연결되어 있지 않아도 이 PC를 쓸 수 있게 하기"를 골라 주세요. 맥에서는 따로 설치할 것이 없습니다.
- 모니터가 없어서 화면을 보낼 수 없을 때는 원격 창 제목에 이유가 나옵니다.
- 이전 버전과도 그대로 연결됩니다. 모니터가 없는 컴퓨터 쪽만 0.8.0으로 올리면 됩니다.

You can now use a computer remotely even when its monitor is off, or when it has no monitor at all.

- When the shared computer has no monitor on, a virtual one is turned on in its place so you get a picture. Until now you could connect, but nothing showed up. Turn the monitor back on and you're back on the normal screen; the virtual one also goes away when you disconnect.
- On Windows, tick "Keep this PC usable even when its monitor is off or unplugged" when you run setup.exe. On a Mac there's nothing to install.
- If there's no monitor and the screen can't be sent, the title of the remote window now tells you why.
- Still works with earlier versions. Only the computer without a monitor needs 0.8.0.

## 0.7.2

맥을 공유할 때 느리고 불편했던 점들을 고치고, 멀리 있는 기기나 느린 회선으로 연결해도 화면이 부드럽게 움직이도록 다듬었습니다. 0.7.0과 0.7.1은 따로 공개하지 않아서, 0.6.1 뒤로 바뀐 것을 여기에 모두 적었습니다.

- "최적 해상도 자동 선택"이 생겼습니다. 상대 화면이 지금 쓰는 기기의 화면보다 크면, 연결해 있는 동안 상대 화면의 해상도를 이쪽에 맞게 낮춥니다. 글자가 더 크고 또렷하게 보이고, 연결을 끝내면 몇 초 뒤에 원래 해상도로 돌아갑니다. 두 기기 모두 0.7.2로 올리면 알아서 동작합니다.
- 해상도가 바뀌는 게 싫다면 대시보드 오른쪽 위에 새로 생긴 톱니바퀴 버튼에서 끄세요. 두 기기 중 한쪽에서만 꺼도 됩니다.
- 맥을 공유할 때 화면이 훨씬 부드럽게 움직입니다. 지금까지는 화면이 조금만 바뀌어도 전체를 새로 보내고 있어서, 사양이 낮은 맥에서 특히 느렸습니다.
- 윈도우에서 맥에 연결했을 때 Ctrl+C, Ctrl+V 같은 단축키가 듣지 않던 문제를 고쳤습니다. 이제 손에 익은 윈도우 단축키를 그대로 누르면 됩니다. 어떤 키가 어떻게 바뀌는지는 README의 "윈도우에서 맥을 쓸 때"에 있습니다.
- 맥에서 나는 소리가 상대 기기에서 들리지 않던 문제를 고쳤습니다.
- 맥을 공유하는 동안 Dock에 Miles Desktop 아이콘이 하나 더 나타나 계속 튀어 오를 수 있던 문제를 고쳤습니다.
- 인터넷으로 멀리 있는 기기에 연결해도 화면이 부드럽게 움직입니다. 지금까지는 거리가 멀수록 1초에 넘어오는 장수가 크게 줄었습니다.
- 회선이 느리면 화면이 1초에 몇 장씩만 넘어오던 문제를 고쳤습니다. 이제는 화질을 조금 낮춰서 움직임을 지키고, 회선에 여유가 생기면 화질을 다시 올립니다.
- 윈도우에서 원격 창을 작게 줄여도 글자가 또렷하게 보입니다.
- 공유 쪽 로그의 `영상:` 줄에 1초에 몇 장을 보냈는지, 회선이 얼마나 멈춰 있었는지가 나옵니다. 화면이 느리거나 자주 멈칫할 때 이유를 찾기 쉬워졌습니다.
- 맥의 설정 파일에 있던 `ctrl_as_command`는 `windows_shortcuts`로 바뀌었습니다. 키를 예전처럼 받고 싶다면 `windows_shortcuts = false`로 두세요.
- 쓰지 않는 코드와 겹치는 코드를 정리했습니다.
- 0.5, 0.6 버전과도 그대로 연결됩니다. 다만 맥에서 다른 맥을 쓴다면 두 기기 모두 0.7.2로 올려 주세요. 공유하는 맥만 올리면 control이 ⌘로 바뀌어 전달됩니다.

This release fixes what made sharing a Mac slow and awkward, and keeps the picture smooth when the other device is far away or the connection is slow. 0.7.0 and 0.7.1 were never published, so this covers everything since 0.6.1.

- New: "Choose the best resolution automatically". If the other device has a bigger screen than yours, its resolution is lowered to match while you're connected, so text is bigger and sharper. A few seconds after you disconnect, the original resolution comes back. Once both devices run 0.7.2, it works by itself.
- If you'd rather keep the resolution as it is, turn it off with the new gear button at the top right of the dashboard. Doing so on either device is enough.
- A shared Mac's screen moves much more smoothly. Until now the whole screen was sent again for every small change, which was especially slow on older Macs.
- Shortcuts like Ctrl+C and Ctrl+V now work when you use a Mac from Windows. Just press the Windows shortcuts you already know. The README lists what each key turns into under "Using a Mac from Windows".
- Fixed sound from a shared Mac not being heard on the other device.
- Fixed a second Miles Desktop icon that could show up and keep bouncing in the Dock while a Mac was being shared.
- The picture stays smooth when the other device is far away. Until now, the farther away it was, the fewer frames got through.
- Fixed only a few frames per second getting through on a slow connection. The picture quality now drops a little to keep things moving, and comes back when the connection allows it.
- Windows: text stays sharp when you make the remote window smaller.
- The `영상:` lines in the sharing log show how many frames per second were sent and how long the connection stood still, which makes it easier to see why the picture is slow or keeps freezing.
- The Mac setting `ctrl_as_command` is now `windows_shortcuts`. If you want keys sent the way they were before, set `windows_shortcuts = false`.
- Cleaned up unused and duplicated code.
- 0.7.2 still connects to 0.5 and 0.6. If you use one Mac from another, update both. If only the shared one is updated, Control arrives as Command.

## 0.6.1

새 기능은 없고, 0.6.0을 쓰면서 불편했던 점들을 고쳤습니다.

- 윈도우에서 다른 기기에 연결했을 때, 키보드로 누른 키가 넘어가지 않고 원격 창의 단축키도 듣지 않던 문제를 고쳤습니다. 오른쪽 Shift와 Num Lock, 화상 키보드나 키를 바꿔 주는 프로그램으로 누른 키도 제대로 전달됩니다.
- 화면이 더 부드럽게 움직입니다. 영상이나 스크롤처럼 화면이 계속 바뀔 때, 보내는 쪽과 보는 쪽 모두 CPU를 훨씬 덜 씁니다.
- 모니터가 꺼져 있는 윈도우 PC에 연결하면 화면이 나오지 않을 때가 있었습니다. 이제 연결하면 모니터를 깨웁니다.
- 다시 연결되거나 모니터를 바꾼 직후에 클릭하면 엉뚱한 곳이 눌리던 문제와, 연결이 끊긴 뒤 마우스 포인터가 계속 보이지 않던 문제를 고쳤습니다.
- 다른 프로그램이 클립보드를 쓰고 있을 때 복사한 글이 넘어가지 않던 문제를 고쳤습니다.
- 대시보드에서 버튼을 눌러도 가끔 반응이 없거나, Tailscale이 응답하지 않으면 화면이 멈추던 문제를 고쳤습니다. 아직 연결하는 중인데 "연결됨"으로 보이지도 않습니다.
- 윈도우에서 세로로 돌려 쓰는 모니터도 똑바로 보입니다.
- 윈도우 설치 버전에서 공유 프로그램이 뜻하지 않게 꺼지면 잠시 뒤 스스로 다시 켜집니다. 메모장에서 다른 인코딩으로 저장한 설정 파일도 읽습니다.
- 맥을 공유할 때 키를 누르고 있는 동안의 반복 입력과 포인터 모양을 바로잡았습니다.
- 0.5와 0.6.0 버전과도 그대로 연결됩니다.

No new features this time, just fixes for things that got in the way in 0.6.0.

- Windows: fixed keys and shortcuts not doing anything in the remote window. Right Shift, Num Lock, the on-screen keyboard and key remapping tools now work too.
- Smoother picture, and both devices use much less CPU while the screen keeps changing.
- Connecting to a Windows PC whose monitor was off could leave you without a picture. It now wakes the monitor up.
- Clicks no longer land in the wrong place right after reconnecting or switching monitors, and the pointer no longer stays hidden after a lost connection.
- Copied text no longer gets lost when another program is using the clipboard at that moment.
- Dashboard: buttons always respond, it keeps updating even when Tailscale doesn't answer, and it no longer says "connected" while still connecting.
- Windows: monitors turned to portrait are shown upright.
- Windows: the sharing program from the installer starts again by itself if it ever stops unexpectedly. Settings files saved in another text encoding work too.
- Mac: fixed key repeat and the pointer shape when sharing a Mac.
- Still connects to 0.5 and 0.6.0.

## 0.6.0

- 이제 소리도 함께 들립니다. 상대 기기에서 영상이나 음악을 틀면 지금 쓰고 있는 기기에서 바로 들을 수 있습니다. 윈도우와 맥 모두 되고, 맥의 소리를 보내려면 macOS 13 이상이어야 합니다.
- 소리가 필요 없을 때는 원격 화면 창에서 Ctrl + Alt + Win + S(맥은 control + option + ⌘ + S)를 눌러 끄면 됩니다. 한 번 더 누르면 다시 들립니다.
- 프로그램 아이콘을 새로 바꿨습니다. 작은 크기에서도 알아보기 쉽게 M 글자 하나만 담았습니다.
- 0.5 버전과도 그대로 연결됩니다. 다만 소리를 들으려면 양쪽 기기 모두 0.6.0으로 올려 주세요.

- You can now hear the other device. Play a video or some music on it and the sound comes out of the device you're using. This works on both Windows and Mac; sending sound from a Mac needs macOS 13 or later.
- Don't want the sound? Press Ctrl + Alt + Win + S in the remote window (Control + Option + Command + S on a Mac) to mute it, and again to bring it back.
- New app icon: just the letter M, so it's easy to spot even when it's small.
- 0.6.0 still connects to 0.5, but you'll need 0.6.0 on both devices to hear sound.

## 0.5.2

첫 공개 버전입니다.

- 화면 언어를 고를 수 있습니다. 한국어, 中文, 日本語, English, Русский, Español, Deutsch, Français 중에서 대시보드 오른쪽 위 지구본 버튼으로 바꾸면 됩니다.
- 밝은 테마가 생겼습니다. 기본은 지금처럼 어두운 테마입니다.
- 누가 원격으로 쓰고 있을 때 공유를 끄면 한 번 더 물어봅니다.
- 윈도우 설치 파일과 포터블 zip을 제공합니다.

First public release.

- Pick your language from the globe button in the dashboard: 한국어, 中文, 日本語, English, Русский, Español, Deutsch or Français.
- New light theme. Dark is still the default.
- Turning sharing off while someone is connected now asks first.
- Windows installer and portable zip.

## 0.5.1

- 공유 중인 기기에서는 다른 기기로 연결하지 않습니다. 두 기기가 서로를 조작하면 화면이 끝없이 겹치기 때문입니다.
- 맥 앱 아이콘이 생겼고, 맥에서 화면을 보내는 속도가 빨라졌습니다.

- A device that's being controlled no longer connects out at the same time, so screens can't end up inside each other.
- Mac app icon, and faster screen sharing on the Mac.

## 0.5.0

- 맥도 공유할 수 있게 됐습니다 (macOS 12.3 이상).

- Macs can now be shared too (macOS 12.3 or later).

## 0.4.0

- 이름을 Miles Desktop으로 바꾸고, 공유와 연결을 대시보드 하나에 모았습니다.

- Renamed to Miles Desktop, with sharing and connecting in one dashboard.
