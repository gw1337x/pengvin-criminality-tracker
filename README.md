# Criminality Tracker

Native Linux PengVIn ABI v1.6 HUD mod that displays the exact numeric Criminal Profile increase or decrease whenever Criminal Profile pop-ups trigger (kills, incapacitations, robberies, clean getaways, etc.), along with your current tier, exact score, and a compact 4-segment tier bar.

## Features

- **Exact numeric deltas:** Shows signed score changes (for example `-3`, `+1.5`, `-5`) in lockstep with the title's Criminal Profile pop-ups, stacking up to 4 recent changes with smooth fade-in and fade-out.
- **Tier & score readout:** Shows the active character, current tier (`Professional`, `Hardened`, `Ruthless`, `Psychopathic`, or `Irredeemable`), exact score (`-100` to `+10`), a 4-segment tier bar, and tier-change callouts when crossing a boundary.
- **Clean HUD behavior:** Automatically hides in pause menus, cutscenes, and loading screens, and stays quiet across save loads without flashing bogus changes.
- **Coexists with other profile mods:** Hooks the post-apply event/UI dispatch sites via PengVIn ABI v1.6 shared detour chains (`host.detours`), so it works alongside **Karma Control** and **Fair Profile** and reflects their multipliers and exemptions.
- **Optional custom event labels:** Place an `event_labels.ini` file in `<mods>/.pengvin/data/criminality-tracker/` with `0xHEXHASH=Label` lines to display custom names beside deltas. Enable **Show event hash** in Mod Settings to see raw event hashes on-screen and in the log.

## Configuration

All options are live-configurable in **Pause -> Settings -> PengVIn -> Mods -> Criminality Tracker**:

- **Display mode:** `On Change` (default), `Always Visible`, or `Off`
- **Corner:** `Bottom-Right` (default), `Top-Right`, `Top-Left`, or `Bottom-Left`
- **Offset X / Y:** Fine-tune placement in pixels (at 1080p scale)
- **Scale / Opacity / Duration (s):** Adjust size, transparency, and popup hold time
- **Show tier bar:** Toggle the 4-segment tier bar (default on)
- **Show partner changes:** Also display Criminal Profile updates affecting the other protagonist (default off)
- **Show small (<1) changes:** Also display sub-1.0 fractional changes that do not trigger a vanilla pop-up (default off)
- **Show event hash:** Show the 32-bit event ID hash beside each delta (default off)
- **Peek Criminal Profile (hotkey):** Unbound by default; bind any key or controller chord in Mod Settings to preview your current tier and score anytime.

## Compatibility

- Built for title build `1.0.2.1` (PE timestamp `1794606036`); loads cleanly dormant on other builds.
- Requires PengVIn Mod ABI `1.6+`. Does not require VISE or ViceHook.
- Compatible with `karma-control` and `fair-profile`.

## License

MIT — see [`LICENSE`](LICENSE).
