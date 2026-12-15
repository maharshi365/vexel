# Vexel

**Alpha** · Vexel is an open-source desktop agent that uses voice commands and screenshots to click, type, and scroll for you.

## Supported operating systems

- Windows (x64)
- macOS (Apple silicon)
- Linux (x64, X11 only)

## How it works

[Hex](https://github.com/anomalyco/hex) transcribes speech locally. For AI tasks, Vexel sends your command, screenshots of the selected display, and task history to [Vercel AI Gateway](https://vercel.com/ai-gateway) for planning and decisions. Set `AI_GATEWAY_API_KEY` to your Gateway key.

Tap **Ctrl + Alt + Space** to toggle hands-free mode. Each phrase runs after a pause, without a wake word or approval prompt. Press **Ctrl + Shift + K** to stop.

## Feedback

Found a bug? [Open an issue](https://github.com/maharshi365/vexel/issues/new) with your operating system and steps to reproduce it. Bug reports are welcome. We don’t have a `CONTRIBUTING.md` yet.
