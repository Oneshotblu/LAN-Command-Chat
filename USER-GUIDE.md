# LAN Command Chat — User Guide

LAN Command Chat sends messages, commands, code and screenshots between computers on the
**same local network**. There's no internet, no accounts and no server: PCs talk to each
other directly, with encryption.

## 1. Install

**Recommended: the setup.** Double-click **LAN-Command-Chat-Setup-…exe**. A short wizard shows what it
will do; choose whether you want a desktop shortcut, whether it starts with Windows, and click
**Install** (or **Update** when an older version is there: your messages and settings are kept).
It installs for you only, so no administrator rights are needed. You'll find it in the Start menu, and
you can uninstall it from Windows *Settings → Apps*. If LAN Command Chat is open, the setup offers to
close it first.

Other ways, if you prefer:

- **Run it without installing.** Double-click `LAN-Command-Chat-…exe`. Nothing else is needed.
- **Install from the program.** Open **Settings → Install on this PC** (or `Install LAN Command Chat.cmd`
  in the zip package).

**It works on any Windows 10/11 PC**, also older Windows 10 versions that were never updated: nothing
else has to be installed first (the Microsoft C++ libraries it needs are inside the program).

The first time a version starts, it checks for a second how the graphics card can draw its window
(Direct3D 12, Vulkan or OpenGL), in an invisible copy of itself, so a faulty or old graphics driver
(for example on some Intel HD PCs) can't stop it: it uses the first way that works and remembers it.
If the graphics card stops responding while the program is open (for example while its driver is being
updated), the program closes and reopens by itself within a few seconds; if that keeps happening it
switches to another way of drawing, and only when none is left does a message say what to do.
A way of drawing that uses the processor instead of the graphics card is chosen only when nothing else works.

**It doesn't start?** Each start is written to a small log: for the program
`%LOCALAPPDATA%\LAN Command Chat\startup.log`, for the setup `%TEMP%\LAN Command Chat Setup.log`
(type the path in the File Explorer address bar). Send it along: it says which Windows, which graphics
card and driver, and what went wrong. Updating the graphics driver (Windows Update, or the PC maker's
site) fixes most drawing problems.

**Windows protected your PC?** The files aren't signed with a paid certificate, so on some PCs Windows
SmartScreen shows a blue window the first time: click **More info › Run anyway**.

**The first time it starts**, Windows may ask *"Allow LAN Command Chat to communicate on these
networks?"*. Click **Allow** so the other PCs can reach this one.

Do the same on every computer that should take part.

## 2. Find the other computers

When the app opens, the left-hand **Devices** list fills with the computers and phones on your network
that are running LAN Command Chat. Each one shows:

- an icon for the kind of device: a **monitor** for a PC, a **phone** for an Android phone (devices
  with versions before 1.0.9 show as PCs until they're updated);
- a **green dot** (online), an **orange dot** (online but in **Do Not Disturb**, also written as "Do not
  disturb" at the top of its conversation) or a grey dot (offline, listed under *Offline*) on the icon's
  corner. Your own Do Not Disturb (🔔/🌙) turns your dot orange on the other devices at once;
- its **name**, **IP address** and Windows computer name. A PC with two network cards (two cables, or
  cable and Wi-Fi) shows **every address** this device can reach it at, one per line, the one in use
  first. To choose which one to use, right-click it › **Address to use** and pick it (★ marks your
  choice; **Automatic** goes back to the default). Messages, files and remote control then use that
  address, and if it stops answering the other one is used until it's back;
- a green **2FA** badge next to the name when that device's remote control is protected by two-step
  verification (an authenticator code is needed besides the master password);
- the **last activity** (for example "3 min ago") and a blue badge with unread messages.

At the bottom left, under this PC's name, three small bars show how busy this PC is: **CPU** (blue),
**RAM** (purple; point at it to see how many GB are in use) and **GPU** (green). They update every
second. Turn them on or off in **Settings › System load**.

A computer is missing? Make sure the app is open on it and that both PCs are on the same network.
Then click the network status at the top right (**Online · …** or **Check network**) to run the
**Network check**, or click **+** to add a PC by its IP address.

**Wake an offline PC.** Every Windows PC announces its network address (MAC) and the app remembers
it. When a PC is offline, open its conversation and click **Wake** to turn it on over the network;
a note says *"Wake signal sent"*. For this to work, Wake-on-LAN must be turned on in the PC's
BIOS/UEFI and in the properties of its network card in Windows; it usually works only with a
network cable.

## 3. Send a message

1. Click a computer in the list.
2. Type or paste in the box at the bottom.
3. Press **Enter** (or click **Send**).

| Keys | What it does |
| --- | --- |
| Enter | Send |
| Shift+Enter | New line |
| Ctrl+Enter | Send everything as a **command block** |
| Ctrl+V | Paste text — or a screenshot if the clipboard holds a picture |
| Ctrl+Shift+S | Take a screenshot |
| Ctrl+F | Search history |
| Esc | Close the image viewer / clear the search |

### Commands and code

- In **</> Command mode**, **Enter** starts a new line (with the same indentation as the line above, like
  a code editor) and only the **Send** button sends, so a long script can't go out by mistake. The
  Command mode switch sits right above Send. To see more lines of code, **drag the small bar at the top
  of the message area** up (or down to make it smaller): the size is remembered, also when you switch
  mode or restart the app.
- Prefer a bigger editor? In **Settings › Command mode** tick **Open the command box in a side panel**:
  Command mode then opens at the right of the chat, as tall as the window (drag its left edge to make it
  wider). **⧉ Detach** puts it in a window of its own (move it to another screen, resize it); **⇤ Dock**
  or closing that window puts it back at the side. **✕** goes back to the message box.
- The **Send** button stays neutral and lights up only when the mouse is on it.
- Turn on **</> Command mode** (or press **Ctrl+Enter** in message mode) to send a command exactly as typed: spaces,
  tabs, indentation and special characters are kept as they are. While you type, the command is
  coloured like in a code editor (Notepad++): commands, parameters, variables, strings, numbers and
  comments each have their colour, and command blocks in the chat are coloured the same way
  (PowerShell, cmd/batch, bash, Python, SQL, JSON and C-like code are recognised). **Tab** indents and
  **Shift+Tab** outdents. After **Send** the box stays in Command mode, ready for the next command.
- Every command block shows a big **Copy Command** button. One click copies it, ready to paste into
  PowerShell or a terminal. A leading `$ ` or `PS> ` prompt is left out of the copy.
- On the PC, commands you **receive** also have **⚡ Run as admin**. After you confirm (the app
  shows who sent it and the exact command), it runs in a PowerShell window opened **as
  administrator**. Windows asks for permission the first time that window opens. While it is open,
  further commands **wait their turn and run one after another**, each shown before it runs. Tick
  *Don't ask again for …* to skip the confirmation for that computer until you close the app. Close
  the PowerShell window to stop. Only run commands you understand and expected.
- The buttons above the message box change with the mode:
  - **Message mode**: **B** bold, *I* italic, bullet and numbered lists.
  - **Command mode**: `` `c` `` inline code, ```` ``` ```` code block (text around it stays normal text),
    the characters the Italian keyboard lacks or hides behind AltGr (**{ }**, **[ ]**, **~**, **`**),
    and **⇥** indent, **⇤** outdent and **#** comment/uncomment for the selected lines.
  You can also type the formatting: `**bold**`, `*italic*`, `` `code` ``, `- item`, `1. item`, and three
  back-ticks ```` ``` ```` around a block.
- **Right-click** in the message box for **Cut**, **Copy**, **Paste** and **Select all** (text you
  selected with the mouse stays selected, so you can cut or copy it). Right-click a
  message for **Copy selected text** (after selecting part of it with the mouse), **Copy message**,
  **Copy command**, **Reply**, **Edit** and **Delete**.

### Screenshots and images

- **Paste:** copy a screenshot (for example with **Win+Shift+S**), then press **Ctrl+V** in the chat
  (or right-click the message box › **Paste**).
- **Capture:** click **📷 Reply with Screenshot** at the top of the conversation (or press
  **Ctrl+Shift+S**). The window hides for a moment, captures your screen, and lets you drag to select
  only part of it.
- **Drag and drop:** drag an image file into the window.
- **Reply with Screenshot:** the button at the top of a conversation (or under any message you
  received) captures your screen and attaches it as a reply.

Pictures are compressed before sending (sharp PNG for normal screenshots, high-quality JPEG for
photos; very large captures are scaled down). A progress bar shows the transfer. In the chat, click a
picture (or **Open**) to see it full size, and use **Copy** and **Save** to keep it.

### Send to several computers

Click **Send to several computers** in the list, tick the computers, write once and send. Each
computer gets its own copy and its own delivery status.

### Delivery status

Under your messages you'll see **Sending…** (with a percentage for images), **✔✔ Delivered**
(the other PC received and saved it), or **⚠ Not delivered** with the reason in plain words and a
**Retry** button.

## 4. Notifications and Do Not Disturb

When a message arrives and the window isn't in front, Windows shows a small notification and the
taskbar button flashes. The green **🔔 Notifications on** button at the top switches to **🌙 Do Not Disturb**:
messages still arrive and are counted, but no pop-ups appear. You can also switch notifications off in
Settings.

## 5. History and search

All messages and pictures are stored **only on this PC**. Type in **Search history** at the top
(or press **Ctrl+F**) to find any message; tick *This conversation only* to narrow it down. Click a
result to jump to it. To delete a conversation: **⋯ → Clear conversation history**.

### Send files (APK, EXE, ZIP, PDF…)

Click **📎 File…** (on the phone **📎 File**), or drag any file into the window. Pictures you choose or
drag in are sent as pictures (with a preview); everything else is sent **as is**, up to 4 GB, encrypted like everything
else, with a progress bar on both sides. You can add a note before sending.

A received file shows its name and size with:

- **Open**: opens it. For programs and scripts (EXE, MSI, BAT, PS1, APK…) the app asks first. Only run
  programs you expected from someone you trust.
- **Show in folder** and **Save as…** to keep a copy elsewhere.
- On the phone: **⬇ Save to Downloads**, which puts it in *Download › LAN Command Chat*. Tap it in
  the Files app to open it (an APK then installs).

On the phone, sending files needs **All files access**. The app opens the Android setting the first
time; turn it on and come back. Received files are kept in the history folder and are deleted with
the message.

### Buttons under each message

Every message always has its buttons underneath: **📋 Copy**, **↩ Reply** and **📷 Reply with
screenshot** for messages you received, **✏ Edit** for your own messages, and **🗑 Delete**. On the
phone they are large buttons, easy to tap.

### Edit a message you sent

Click **✏ Edit** under one of your messages. Its text goes into the message box with an
*Editing your message* bar. Change it and press **Enter** or **Save ✓**; **Esc** or **Cancel** leaves
it as it was. The new text replaces the old one **here and on the other computer**, and both show
*edited*. If the other computer is off, it gets the change as soon as it's back online.

### Delete a message for everyone

Click **🗑 Delete** under a message.
After you confirm, the message and its picture are removed **from your history and from the other
computer's history**. If the other computer is off, it's deleted there as soon as it's back online.

### Remove a computer from the list

Point at a computer in the list and click the small **✕**, right-click it, or use **⋯ → Remove from
list** in its conversation. You can also delete your conversation with it. A removed computer stays out
of the list even while it's on the network. It comes back only if it sends you a message or you add it
again with **+ Add a PC by address**.

## 6. Home bot: your home, by writing

The **🏠 Home** chat lets you type commands for your smart home, such as *"turn on the kitchen
light"*, *"spegni tutte le luci"* or *"what's the temperature in the bedroom?"*, and shows the
answer.

Alexa and Google Home only accept typed commands through Amazon's and Google's internet servers.
To keep everything inside your network, the bot uses **Home Assistant**, a free home hub that runs
on your network and controls the same lights, plugs, thermostats and sensors. Devices you use with
Alexa or Google Home can usually be added to Home Assistant too.

Set it up once:

1. In Home Assistant open your **Profile › Security › Long-lived access tokens**, create a token
   and copy it.
2. In LAN Command Chat open **⚙ Settings › Home bot**. Tick **Use the home bot**, enter the address
   (for example `http://homeassistant.local:8123` or `http://192.168.1.10:8123`), paste the
   token, and optionally the language (`it`, `en`…).
3. Click **Test connection**, then **Save**. **🏠 Home** appears at the top of the list.

In the chat, the **Quick** buttons send common commands in one tap, and **⟳ Again** repeats a
command. The bot only talks to addresses inside your local network; internet (`https://`) addresses
are refused. To turn it off, use **⋯ › Turn off the home bot** or untick it in Settings.

## 7. Remote control: see and use another PC's screen

You can see another computer's screen live and use its mouse and keyboard, like sitting in front of
it. Everything stays inside your network and is encrypted like the messages.

**Connect:** open the conversation with that computer and click **🖥 Remote** at the top (or right-click
the computer in the list). Choose **See the screen and use its mouse and keyboard** or
**Only see the screen**, then **Connect**.

**Who decides:**

- Normally the person at the other computer gets a prompt, *"… wants to see and control your
  screen"*, and chooses **Allow control**, **View only** or **Deny**. With no answer within a minute, the
  answer is no.
- With the **master password** you connect without anyone there clicking Allow, for example to reach
  your own PC in another room. Tick *Use the master password* and type it. If that PC uses **two-step
  verification**, also type the 6-digit code its authenticator app shows right now. After 5 wrong
  passwords or codes, that computer refuses further tries for 5 minutes.

**While connected**, the other screen fills the window:

- Move, click, right-click, drag and scroll on the picture. The mouse's **Back** and **Forward**
  buttons work on the other PC too. Type normally, and shortcuts like Ctrl+C, Ctrl+V, Alt+F4 and the
  arrows go to the other PC. Mouse buttons and keys are sent in a way that works better with games
  and unusual programs.
- The toolbar at the top has **Mouse & keyboard** on/off (to only watch), **Type…** to send a long
  text, **Keys ▾** for keys Windows keeps for itself (**Start**, **Alt+Tab**, **Task Manager**, Esc,
  Enter), the screen to show, the quality (**Fast**, **Balanced**, **Sharp**, **Data saver**), the
  fps limit (**30** or **60**), **Stats**, the speaker button, **Share clipboard** and **⛶ Full
  screen**. In a narrow window or on the phone it wraps onto more rows, so every button stays
  visible.
- **Data saver** sends 30 pictures a second and a lighter picture (at most 1920 px wide) for slow
  Wi-Fi. **Stats** shows over the picture the fps, speed (Mbit/s), codec, resolution and ping.
- The **speaker** button turns the other PC's sound on or off; the choice is remembered between
  starts. If that PC has no sound, the toolbar says *"No audio from this PC"*. **Share clipboard**
  (on by default) shares copied text and pictures in both directions (on the phone only text).
- Next to the fps counter a small menu shows **how the picture arrives**: **PyroWave**, **H.264 · NVENC**
  (the graphics card's video encoder) or **JPEG**. Open it to choose for this session: **Auto** (the shared
  PC picks the best one both PCs can do), **PyroWave**, **H.264** or **JPEG**; only the ones that work on
  both PCs are listed. Point at it for details. On a narrow phone screen it is left out when there is no room.
- The window takes the proportions of the other PC's monitor when its picture arrives (and when you pick
  another screen), so there are no black bars; when the session ends it gets its old size back. **Type…**
  opens its box under the picture and the window grows by that height; in full screen it is a floating
  bar at the bottom that you can resize.
- **Drop a file** from Explorer on the window and it is sent to that PC's chat like any other file.
- **Screen 1 (main) / Screen 2 / All screens**: when the other PC has several monitors you see its main
  one first; pick another here.
- **■ Stop** ends the session. Closing the window (✕ or Alt+F4) while you look at the other screen
  also just ends the session and brings you back to the chat: LAN Command Chat stays open (close it
  again to quit). While you control the other PC, Alt+F4 goes to that PC instead.

### Use a single app

Next to **See the screen and use its mouse and keyboard** and **Only see the screen**, the Remote
window has a new choice: **Single app…**. Instead of the whole screen you use one app of the other
PC only.

- The app opens as a normal window on your desktop, with the title and icon of that app and the
  name of the PC.
- The permission is the same as remote control: **Allow** on the other PC, or the master password
  plus the code if two-step verification is on. The list of open apps arrives only after the
  permission is given. Choose from the list, with icons and a search box (**Refresh** updates it).
- You see that app's menus, drop-down menus and dialog windows too; the other windows on the PC
  stay private.
- If you resize the window on your PC, the app on the other PC changes size too.
- You hear **only the sound of that app** (Windows 11 and recent Windows 10; on other versions you
  hear the PC's sound). Shared clipboard, **Stats**, quality, **Data saver** and reconnecting work
  like in normal remote control.
- A thin bar at the top has **Stop**, **Change app**, audio, clipboard, **Stats** and quality.
  Closing the window is the same as **Stop**.
- If the app is closed on the other PC, you see *"The app was closed on \<PC\>"*.
- On the other PC the red bar says *"Sharing \<app\> with \<PC\>"* and Stop/Pause work as usual.
  The chosen app is brought to the front when you use it: if someone puts another window over it,
  you see that too.
- On an Android phone the chosen app is shown full screen, with zoom like in normal remote control.
- Both PCs need version 1.5.0: with an older PC the **Single app…** choice is greyed out and
  suggests updating it.
- Everything stays on your local network, encrypted like the rest: no server, no relay.
- Lighter on the processor: when the app is on a single screen it is captured straight from the
  graphics card.

**Sound.** During the session you hear the sound of the controlled PC, also on an Android phone.
Nothing is sent while it is silent; with sound it uses about 1.5 Mbit/s, fine for a local network.

**Shared clipboard.** With **Share clipboard** on, text and pictures copied on one PC can be pasted
on the other, in both directions (on the phone only text). It stops when you click Pause or Stop,
and whatever was in the clipboard before the session started is not shared.

**Awake during the session.** The controlled PC stays awake: it does not go to sleep or turn off
its screen while someone is controlling it.

**Speed.** The shared PC takes its screen straight from the graphics card, which also says when
something changed (about 1 ms instead of about 30 ms per picture; up to 60 pictures a second, or 30
with the fps limit or **Data saver**, on **Fast** and **Balanced**). The next picture is already on
its way while your PC shows the previous one
(at most two at a time, so nothing piles up). Only the parts of the screen that change are sent (a typed letter is a few kilobytes, not
the whole screen), compressed on all the processor's cores, and the mouse and keys are sent at once.
HDR monitors are converted to normal colours with Windows' own brightness setting. Choose
**Fast** on a slow Wi-Fi, **Sharp** to read small text. If the network slows down, the picture
becomes a little lighter to stay smooth, and turns sharp again when the network is free. The fps
counter in the toolbar shows how fluid it is; **Stats** shows more details.

**When it seems stuck.** Windows itself blocks remote control in a few moments, and a yellow note on
the picture says so:

- a **security prompt** (UAC "Do you want to allow…", for example after *Run as admin*), **Ctrl+Alt+Del** or
  the **lock screen**: only someone at that PC can answer it; the picture continues afterwards;
- a window that runs **as administrator** is in front (PowerShell opened as admin, Task Manager…): Windows
  ignores mouse and keyboard from normal programs there, even Alt+Tab. Someone at that PC can press
  **Allow admin windows** on the red bar (Windows asks them once) or close that window. To make it always
  work, even with nobody there, turn on **Settings › Remote control › Control administrator windows too**
  on that PC: Windows asks once, right away, and then administrator windows can be controlled like any
  other every time LAN Command Chat starts there, with no more questions. (A small helper copy of the app runs as administrator for this; it
  only plays the remote mouse and keyboard, and it closes with the app or when you turn the option off.)

**If the connection drops.** The viewing window tries again by itself, up to 5 times, showing
*"Reconnecting… (2/5)"* with a **Cancel** button. This does not happen if someone clicks Stop.
If the connection really drops, both PCs notice within about 12 seconds. Connecting again
from the same computer always works: it replaces the old session on the shared PC.

**On the shared computer** a red bar stays on top of the screen the whole time: *"… is controlling your
screen"*, with **Pause control** (they can only watch until you click **Allow control**) and **Stop
sharing**, plus **Allow admin windows** while an administrator window blocks remote control. Closing the
bar also stops sharing.

**Settings › Remote control:**

- **Let other computers ask to see and control this PC**: untick it to refuse every request.
- **Master password**: type it twice (at least 6 characters) and **Save**. To change it or to remove it
  (tick **Remove the master password**), you also have to type the **current** master password. Anyone
  who knows it can control this PC without asking, so choose a long one.
- **Use PyroWave (GPU wavelet, for fast wired networks) when the other PC can**: on by default. PyroWave
  is a video format that runs on the graphics card (Vulkan): very fast and sharp, but it sends about
  50–200 Mbit/s while the screen moves, so it suits a cable or a good network; on a slow Wi-Fi choose
  **H.264** or **JPEG** in the toolbar menu (or turn this off). It is used only when both PCs have a graphics
  card that supports Vulkan; otherwise H.264 or JPEG is used automatically.
- **Control administrator windows too**: remote mouse and keyboard also work in windows opened as
  administrator. Windows asks you once, when you turn it on (and once more when you turn it off); the app
  doesn't ask anything when it starts. If it shows a warning here, click **Turn on again**.
- **Two-step verification**: click **🔐 Set up with an authenticator app…**. A **QR code** appears: in an
  authenticator app on your phone (Google Authenticator, Microsoft Authenticator, Authy…) add an account
  and scan it (or type the key shown under it). Type the 6-digit code the app shows, click **Confirm**,
  then **Save**. From then on, connecting with the master password also needs the current code from your
  phone, so the password alone isn't enough. A code works once and changes every 30 seconds; the phone's
  clock must be right. **Turn off** removes it; **New QR code…** sets it up again (the old one stops
  working). Requests the person at the PC allows by clicking don't need a code.

Only Windows PCs can share their screen. The phone app can **see and control** a PC:

- **Two fingers zoom**: spread them to zoom in (up to 8×) on the part you need, pinch to zoom out, and move
  both fingers to slide around. **⤢ Fit** in the toolbar shows the whole screen again.
- **Tap** the picture to click there, **drag** with one finger to drag, **Right-click** makes the next
  tap a right click, **▲ ▼** scroll and **Type…** writes text.
- **Touchpad**: the free space under the picture (or beside it, with the phone sideways) works like a
  laptop touchpad. Slide a finger there to move the pointer (faster swipes move it further), tap to click
  where the pointer is, and hold the finger still for a moment, then slide, to drag. A white ring on the
  picture shows where the pointer is.

## 8. Security

- Messages travel **directly** between PCs on your network and are **end-to-end encrypted**
  (Noise protocol: X25519 key exchange + ChaCha20-Poly1305). Nothing is sent to the internet.
- Each PC has its own security key. The first time two PCs talk, they remember each other's key.
- **Verify a PC:** open the conversation and click **Not verified** (or **⋯ → Verify safety code**).
  Both PCs show the same 15-digit safety code. If they match, click **Codes match**. The PC then
  shows **🛡 Verified**.
- If a PC's key ever changes (for example the app was reinstalled there, or another computer pretends
  to be it), messages with it are **blocked** and you'll see a red warning. Compare the new safety
  code with the other person before accepting it.
- Remote control uses the same encrypted connection. The master password is never stored as text:
  the PC keeps only a salted, strengthened fingerprint of it. Two-step verification uses standard
  6-digit time codes (TOTP, RFC 6238), each accepted only once.

## 9. Settings

**Closing the window.** On the PC, the window's **✕** doesn't quit LAN Command Chat: it keeps running
in the notification area (the icons next to the clock; it may be under the **^** arrow), so messages,
notifications and screen sharing go on. **Click the icon** to open the window again. To really close
the program, **right-click the icon › Quit LAN Command Chat**. Starting it again (from the Start menu
or the desktop) while it runs just shows the open window. A request to see this screen, or a command
to run as administrator, brings the window back by itself.

Click **⚙ Settings** (top right):

- **Display name**: how this PC appears to others.
- **History folder**: where messages and pictures are kept. Changing it moves your history.
- **Start with Windows**: open automatically when you sign in (straight into the notification area).
- **Closing**: untick *✕ keeps it running in the notification area* to make ✕ quit the program again.
- **Network port**: the port for messages (default 47821). Other PCs notice the change by themselves.
- **Theme**: Match Windows, Light or Dark.
- **Notifications**: desktop pop-ups on or off. On the PC, *Tell me when a device comes online or goes
  offline* (on by default) shows "Design Laptop is online" / "… went offline": a small note in the
  window, or a desktop notification when the window is in the background or in the notification area
  (not during Do Not Disturb). Going offline is told after a few seconds, so a short hiccup isn't
  news; several changes at once become one note, and nothing is told while the app is starting.
- **System load**: show or hide the CPU / RAM / GPU bars under this PC's name.
- **Home bot**: Home Assistant address, access token and language for the 🏠 Home chat (see section 6).
- **Remote control**: allow screen-sharing requests, the master password and two-step verification with
  an authenticator app (see section 7).
- **About**: the app name and version, for example "1.1.0". The number is MAJOR.MINOR.PATCH: the last
  goes up for bug fixes, the middle for new features and the first for big changes; it is also in the
  file names (`LAN-Command-Chat-Setup-1.1.0.exe`, `LAN-Command-Chat-1.1.0.apk`).

## 10. When computers can't see or reach each other

Open the **Network check** (click the network status at the top right). It explains what's wrong and
offers a fix button where it can:

| Message | What to do |
| --- | --- |
| *Windows Firewall is blocking LAN Command Chat* | Click **Allow through firewall** and choose **Yes** in the Windows prompt. |
| *This network is set to "Public"* | If it's your home or office network, set it to **Private** in Windows network settings, or allow the app through the firewall. |
| *Port … is already in use* | Another copy of the app (or another program) is using the port. Close it or pick another port in Settings. |
| *This PC isn't connected to a network* | Connect to Wi-Fi or a network cable. |
| *No other PCs found yet* | Open the app on the other PC. Guest and hotel Wi-Fi often keep devices apart. Use **Add PC by address** or a home/office network. |

The app uses **UDP port 47820** to find PCs and **TCP port 47821** (changeable) for messages,
only inside your local network.

## 11. Android phone app

`LAN-Command-Chat-<version>.apk` is the same app for Android 8 and newer. It talks to the Windows
version (and to other phones) with the same encryption, and it **works only on local Wi-Fi**: it
never uses mobile data, and it stops networking when the phone leaves Wi-Fi.

**Install from your PC with a QR code, no internet needed:** on the PC, open **Settings › Android app**
and click **Get the Android app** (or **Phone? Get the Android app** in the **+** dialog). A QR code
appears: scan it with the phone camera. The phone must be on the same Wi-Fi. When Android asks,
allow installing apps from your browser. Keep the dialog open while the phone downloads the file
(the link stops working when you close it, and expires after 10 minutes anyway); it shows
*Downloaded 1 time* when the phone has downloaded the app. If this PC has more than one network
address, choose the right one from the menu in the dialog. If the app isn't included next to the
program, the dialog says so and lets you **Choose APK file…** from the PC.

**Install another way:** copy the .apk to the phone and open it. Android asks to allow installing
apps from that source the first time. You can also use `adb install LAN-Command-Chat-<version>.apk`.

**Use:**

- The first screen lists the computers on the same Wi-Fi. Tap one to open the conversation and use
  the **←** arrow (or the phone's Back button) to return.
- Above the message box there are two rows of buttons spread over the whole width. The top row
  changes with the mode: **B**, *I*, **• List**, **1. List** for messages; code characters (`` `c` ``,
  ```` ``` ````, `{ }`, `[ ]`, `~`, `` ` ``, `|`, `\`, ⇥ indent) in Command mode. The bottom row is
  always the same: **📋 Paste** (insert copied text), **📎 File** and **</> Command** (on = blue). On
  the phone, Enter adds a new line, and the **➤** button sends.
- **Copy Command** puts the command on the phone's clipboard.
- **Screenshots:** Android doesn't let apps capture the screen without extra prompts, so take the
  screenshot with the phone's buttons (usually Power + Volume down). Then tap **📷** (Reply with
  Screenshot) or **🖼 Picture** and tap it in the list. The first time, allow access to your photos.
- Received pictures: **Open** shows them full size. **Save** puts them in *Pictures › LAN Command Chat*
  in your Gallery.
- Notifications, Do Not Disturb (🔔/🌙), history search (🔍), Network check (the coloured dot) and
  Settings (⚙) work as on the PC.
- While the app is in the background, Android may pause it after a while to save battery. Open it to
  receive messages again; anything not delivered is shown as *Not delivered* on the PC with **Retry**.

If the phone shows **Not connected to Wi-Fi**, connect to the same Wi-Fi as the computers. Guest Wi-Fi
networks often keep devices apart. Then use **+ Add a PC by address** with the PC's IP address.

## 12. Updates

On the PC, LAN Command Chat looks for new versions on its GitHub page
(https://github.com/Oneshotblu/LAN-Command-Chat) a few seconds after it starts and then every 6 hours.
This is the only time it contacts the internet, and it only reads the public release list.

When a newer version is there, a red **⬆ Update to …** button appears at the top. Click it to see what's
new, then **Update now**: the new setup is downloaded, checked (size and SHA-256 fingerprint published by
GitHub), and installed; LAN Command Chat closes and opens again by itself, with your messages and
settings. **Later** keeps the current version. Before replacing the program the setup makes sure it's
really closed (any remote session ends): it asks it to close, and if it's still open after a few
seconds it ends its process. The same happens when you run a newer setup by hand and click **Close it
and continue**.

In **Settings › Updates** you can turn the automatic check off, or click **Check now**.

## 13. Uninstall

Windows **Settings → Apps → LAN Command Chat → Uninstall**, or run
`"LAN Command Chat.exe" --uninstall`. Your history stays in
`%APPDATA%\LAN Command Chat`. Delete that folder if you don't need it.
