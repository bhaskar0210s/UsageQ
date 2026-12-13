<p align="center"><img src="docs/icon.png" width="128" alt="Usage? app icon"></p>

<h1 align="center">Usage?</h1>

<p align="center"><b>How much Claude have I used?</b><br>
A tiny, native macOS menu bar app for your Claude Code limits and spending.</p>

<p align="center">
  <img src="docs/menubar-dark.png" width="90" alt="Usage? in the menu bar: two small meters and 38%">
  &nbsp;
  <img src="docs/menubar-light.png" width="90" alt="Usage? in a light menu bar">
</p>

<p align="center">
  <img src="docs/menu-dark.png" width="320" alt="Usage? menu, dark">
  &nbsp;&nbsp;
  <img src="docs/menu-light.png" width="320" alt="Usage? menu, light">
</p>

<p align="center"><sub>Screenshots use made-up demo data.</sub></p>

## What you see

- **Your limits as meters.** Session and weekly limits (including model-specific ones such as *Fable weekly*) show how much is used, with marks at 50%, 75% and 100%.
- **Pace on the meter itself.** A thin marker shows the *even pace*: where you'd be with steady use. The gap between it and your usage is your reserve (green) or how far over pace you are (orange).
- **Plain answers.** *12% in reserve*, *At this pace: lasts until reset*, or *100% by Wed 9:14 AM*. Resets are shown as clock times, *Resets 6:15 PM · in 2h 29m*.
- **Spending.** Cost and tokens for Today, This week, Last week and the last 30 days, estimated at API prices from your local Claude Code logs.
- **30 days at a glance.** Daily cost and token bars, with your top two models over those 30 days. Hover a day to see that day's totals and top two models instead.
- **Notifications at your percentages.** Type `50,75` under Settings › Notify at, and Usage? tells you when a limit reaches each value, once per reset period.
- **The essentials, nothing else.** Your plan, the disk space Claude Code uses, Settings and Quit, all in one footer.
- **In the menu bar.** Two tiny meters (session and weekly) and how much of your session you've used.

## Install

You need a Mac with Apple silicon running macOS 26 or later, and to have signed in to Claude Code at least once. Install it with Homebrew:

```sh
brew install bhaskar0210s/tap/usageq
```

This installs `/Applications/UsageQ.app`, which Finder shows as **Usage?**, and the `usageq` command. Open the app once from Applications or Spotlight; macOS opens it without any warning. On first launch it adds itself to Login Items; turn that off under ⚙︎ → Launch at login.

**Or download it:** get `UsageQ.zip` from the [latest release](../../releases/latest), unzip it and move `UsageQ.app` to Applications. The app is not notarized by Apple, so the first time you open it macOS will ask you to confirm: open it once, then choose **Open Anyway** in System Settings → Privacy & Security.

**Or build it yourself** with the Xcode Command Line Tools (`xcode-select --install`) and Rust (`brew install rust`):

```sh
git clone https://github.com/bhaskar0210s/UsageQ.git
cd UsageQ
make install
```

`make install` builds the app, installs it as `/Applications/UsageQ.app`, links the `usageq` command into `~/.local/bin` and starts the app. `make uninstall` removes everything again.

> **Why UsageQ?** The app is called **Usage?**, but a question mark can't go in repository names or terminal commands, so those use **UsageQ** / `usageq`.

## Using it

- **Click the meters icon** to open the card. Every click refreshes the numbers.
- **Hover the bars** to inspect any of the last 30 days. Move the pointer down and the day stays selected while you read it. Move away and the box goes back to the whole 30 days.
- **⚙︎ Settings** open right inside the card: refresh every 5 minutes (the default), 15 minutes or 1 hour, or Off; Notify at; launch at login; and show Claude Code's data in Finder. **Done** (or ⚙︎ again) takes you back. With refresh Off, the numbers update only when you open the menu (and once at launch), and so do the Notify at checks.
- **Notify at** takes whole percentages separated by commas, like `50,75` or `50,75,90`; leave it empty for no notifications. Each limit (the session and each weekly limit) notifies once per value per reset period, checked whenever the numbers refresh. macOS asks for permission the first time. To keep the notifications on screen until you close them, choose **Persistent** in System Settings › Notifications › Usage?.
- **⏻ Quit**, or press ⌘Q while the card is open.
- When something needs your attention, a note at the top of the card says what happened and what to do, step by step, and how old the numbers below are. Claude Code's sign-in, for example, runs out every few hours and renews itself whenever Claude Code runs; until then, Usage? checks for the new sign-in every minute without contacting Claude.

## For scripts and agents

```sh
usageq          # readable summary
usageq --json   # limits, pace, spending (30 daily points, top models per day and overall), disk use
```

```text
Claude · you@example.com · Max 20x · updated just now
Session        38% used  resets in 2h 29m   12% in reserve · lasts until reset
Fable weekly   52% used  resets in 4d 1h    10% over pace · 100% in 2d 17h
Today          $8.35       24.5M tokens
This week      $134.12     363M tokens
Last week      $249.40     668M tokens
Last 30 days   $961.07     2.6B tokens
  Opus 5.5     $749.40     1.9B tokens
  Sonnet 5.5   $104.50     348M tokens
Storage        1.4 GB
```

## How it works

- **Limits** come from the endpoint Claude Code uses for `/usage` (`api.anthropic.com/api/oauth/usage`). The app uses Claude Code's own login token. It reads the token from Claude Code's Keychain item through `/usr/bin/security`, which that item already trusts, so there's no prompt. Each request runs in a short-lived `/usr/bin/curl` process with the token passed on stdin. Nothing is stored or sent anywhere else.
- **Pace** compares your usage with steady use since the window opened. If your current rate would reach 100% before the reset, you see when.
- **Spending** is read from `~/.claude/projects/**/*.jsonl`. Each API response counts once, even though Claude Code logs it repeatedly. Prices follow Anthropic's API list prices, including cache writes (5-minute vs 1-hour), long-context tiers and fast mode. These are API-equivalent estimates; a subscription doesn't bill this way.
- The usage endpoint rate-limits bursts. The app calls it at most every 30 seconds and backs off when told to; the local log scan runs on every click.
- **Notifications** are posted by the app itself after a refresh, through macOS's own notification system. Nothing is sent anywhere else.

## Small on purpose

About 17 MB of memory when idle and about 23 MB after the card has been opened and used, where it stays. An empty AppKit menu bar app takes about 15 MB on the same Mac. Measured on macOS 27.2: idle 10 seconds after launch, and after 20 rounds of opening the card, hovering every bar and opening Settings. The whole app is under 400 KB on disk: a 140 KB app, the 86 KB `usageq` command and the icon.

- Written in Rust without its standard library. The data layer (`src/`) calls the system's C library directly; the app (`src/app/`) reaches AppKit through a small hand-written Objective-C layer, and the card is a single custom-drawn view using SF Pro, SF Symbols and system colors.
- Keychain and network access run in short-lived helper processes, so no networking stack stays loaded.
- The log scanner reads only newly appended lines after the first pass. That first pass finds usage records with NEON vector instructions, so 30 days of logs (about 2 GB here) take about 0.4 s. Its buffers live on their own memory pages and are handed back to the system after every pass.
- Routine refreshes run at background priority, so they stay on the efficiency cores. Opening the card refreshes at full speed.
- The card is drawn on the CPU into a plain image that macOS shows as it is. Drawing it the usual way would load Metal into the app and keep megabytes of GPU buffers for its lifetime. While the card is open, the clock-driven parts update once a minute.

```sh
make leakcheck   # Apple's `leaks` on the CLI, then on the app through 100 cycles of refresh, hover and Settings
make test        # unit tests for the data layer
make clicktest   # opens the real menu on demo data and uses it: Settings, typing in Notify at, Done, hover
```

`leaks` reports no leaks in the CLI, or in the app after 100 cycles.

## Develop

```sh
make            # app + CLI in build/
make dev        # build with symbols and test hooks:
                #   --soak N                         refresh, hover and Settings cycles, printing memory
                #   --click-test [out.png|quit|cmdq] click through the open menu, checking each step
                #   --notify-test                    send one test notification and report what macOS says
                #   --render out.png --demo          draw the card with demo data (--dark, --day N, --stale, --settings)
                #   --render-bar out.png [--dark]    draw the menu bar item
```

```
src/        data layer: limits API, credentials, log scanner, pricing, pace, storage
src/bin/    usageq command-line tool
src/app/    AppKit menu bar app and its Objective-C bindings
tools/      the app icon, drawn with Core Graphics (make icon)
```

## Acknowledgements

Thanks to [CodexBar](https://github.com/steipete/CodexBar) (MIT), whose open-source Claude provider documents the usage endpoint and credential handling. Usage? is an independent, Claude-only app with its own design and code.

## License

MIT. Usage? is an independent project, not affiliated with or endorsed by Anthropic. Claude is a trademark of Anthropic.
