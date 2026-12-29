//! Pure-Rust Criminal Profile tracking, tier math, pending-hook pairing, and HUD feed animation.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::labels::EventLabels;

/// `joaat("jason")` and `joaat("lucia")` story-character record keys.
pub const KEY_JASON: u32 = 0x257E_5BAC;
pub const KEY_LUCIA: u32 = 0x2FE5_AF54;

/// `PLAYER::GET_PLAYER_CHARACTER_HASH` model/character hashes.
pub const HASH_JASON: u32 = 0x072B_3FF4;
pub const HASH_LUCIA: u32 = 0xD058_819F;

/// Silent internal temperament housekeeping event skipped by the vanilla pop-up dispatcher.
pub const SILENT_EVENT_ID: u32 = 0x943F_C5F5;

/// Score range used by the title's temperament system.
pub const SCORE_MIN: f32 = -100.0;
pub const SCORE_MAX: f32 = 10.0;

/// Condition value indicating permanently locked Irredeemable state (`record + 0x148`).
pub const COND_IRREDEEMABLE: u32 = 3;

/// Maximum stacked delta lines shown simultaneously on the HUD card.
pub const MAX_FEED_ENTRIES: usize = 4;

/// Maximum queued pending constructor records kept between `0x5cc9fe0` and `0x5b679b0`.
const MAX_PENDING_CTORS: usize = 16;

/// Maximum age for pairing `0x5cc9fe0` with `0x5b679b0` (they execute ~6 instructions apart).
pub const PENDING_CTOR_TTL: Duration = Duration::from_millis(250);

/// Smooth fade-in and fade-out timings for HUD entries and the card container.
pub const FADE_IN_SECS: f32 = 0.20;
pub const FADE_OUT_SECS: f32 = 1.00;

/// Epsilon below which a net score change is treated as zero/clamped.
const SCORE_EPS: f32 = 0.005;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Character {
    Jason,
    Lucia,
}

impl Character {
    pub const fn from_key(key: u32) -> Option<Self> {
        match key {
            KEY_JASON => Some(Self::Jason),
            KEY_LUCIA => Some(Self::Lucia),
            _ => None,
        }
    }

    pub const fn from_player_hash(hash: u32) -> Option<Self> {
        match hash {
            HASH_JASON => Some(Self::Jason),
            HASH_LUCIA => Some(Self::Lucia),
            _ => None,
        }
    }

    pub const fn key(self) -> u32 {
        match self {
            Self::Jason => KEY_JASON,
            Self::Lucia => KEY_LUCIA,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Jason => 0,
            Self::Lucia => 1,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Jason => "Jason",
            Self::Lucia => "Lucia",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Tier {
    pub name: &'static str,
    pub top: f32,
    pub color: [f32; 4],
}

pub const fn rgba_hex(rgb: u32, a: f32) -> [f32; 4] {
    [
        ((rgb >> 16) & 0xFF) as f32 / 255.0,
        ((rgb >> 8) & 0xFF) as f32 / 255.0,
        (rgb & 0xFF) as f32 / 255.0,
        a,
    ]
}

/// Ordered lowest-to-highest temperament tiers matching the title's thresholds.
pub const TIERS: [Tier; 4] = [
    Tier {
        name: "Psychopathic",
        top: -71.0,
        color: rgba_hex(0xD6362B, 1.0),
    },
    Tier {
        name: "Ruthless",
        top: -41.0,
        color: rgba_hex(0xE07A22, 1.0),
    },
    Tier {
        name: "Hardened",
        top: -11.0,
        color: rgba_hex(0xE0B82A, 1.0),
    },
    Tier {
        name: "Professional",
        top: SCORE_MAX,
        color: rgba_hex(0x3FAE5A, 1.0),
    },
];

pub const COLOR_IRREDEEMABLE: [f32; 4] = rgba_hex(0xB3261E, 1.0);
pub const COLOR_POSITIVE: [f32; 4] = rgba_hex(0x4ADE80, 1.0);
pub const COLOR_NEGATIVE: [f32; 4] = rgba_hex(0xF87171, 1.0);
pub const COLOR_NEUTRAL: [f32; 4] = rgba_hex(0xCBD5E1, 1.0);

pub fn tier_index(score: f32) -> usize {
    for (i, t) in TIERS.iter().enumerate() {
        if score <= t.top {
            return i;
        }
    }
    TIERS.len() - 1
}

pub fn tier_name_and_color(score: f32, cond: u32) -> (&'static str, [f32; 4]) {
    if cond == COND_IRREDEEMABLE {
        ("Irredeemable", COLOR_IRREDEEMABLE)
    } else {
        let t = TIERS[tier_index(score)];
        (t.name, t.color)
    }
}

/// Format a signed delta cleanly: integers omit `.0` (`-3`, `+5`), fractional values show 1 decimal
/// (`-1.5`, `+0.5`), and tiny non-zero values show 2 decimals (`-0.05`).
pub fn format_delta(delta: f32) -> String {
    if !delta.is_finite() || delta.abs() < 0.0005 {
        return "0".to_owned();
    }
    let sign = if delta > 0.0 { "+" } else { "-" };
    let mag = delta.abs();
    let rounded_int = mag.round();
    if (mag - rounded_int).abs() < 0.005 {
        return format!("{sign}{}", rounded_int as i32);
    }
    let rounded_tenth = (mag * 10.0).round() / 10.0;
    if (mag - rounded_tenth).abs() < 0.005 {
        return format!("{sign}{rounded_tenth:.1}");
    }
    format!("{sign}{mag:.2}")
}

/// Format an absolute Criminal Profile score cleanly (`-38`, `-38.5`, `+4`, `0`), never rounding
/// across a tier boundary (e.g. `-10.96` never displays as `-11` next to `Professional`).
pub fn format_score(score: f32) -> String {
    if !score.is_finite() {
        return "0".to_owned();
    }
    if score.abs() < 0.05 {
        return "0".to_owned();
    }
    let actual_tier = tier_index(score);
    let rounded_int = score.round();
    if (score - rounded_int).abs() < 0.05 && tier_index(rounded_int) == actual_tier {
        let iv = rounded_int as i32;
        return if iv > 0 {
            format!("+{iv}")
        } else {
            format!("{iv}")
        };
    }
    let rounded_tenth = (score * 10.0).round() / 10.0;
    if tier_index(rounded_tenth) == actual_tier {
        if rounded_tenth > 0.0 {
            return format!("+{rounded_tenth:.1}");
        }
        return format!("{rounded_tenth:.1}");
    }
    // Right above a tier threshold (e.g. -10.996): truncate toward zero to 2 decimals so the
    // displayed number never crosses into the lower tier.
    let trunc_hundredth = (score * 100.0).trunc() / 100.0;
    if trunc_hundredth > 0.0 {
        format!("+{trunc_hundredth:.2}")
    } else {
        format!("{trunc_hundredth:.2}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    OnChange = 0,
    AlwaysVisible = 1,
    Off = 2,
}

impl DisplayMode {
    pub const fn from_choice(idx: u32) -> Self {
        match idx {
            1 => Self::AlwaysVisible,
            2 => Self::Off,
            _ => Self::OnChange,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    BottomRight = 0,
    TopRight = 1,
    TopLeft = 2,
    BottomLeft = 3,
}

impl Corner {
    pub const fn from_choice(idx: u32) -> Self {
        match idx {
            1 => Self::TopRight,
            2 => Self::TopLeft,
            3 => Self::BottomLeft,
            _ => Self::BottomRight,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TrackerSettings {
    pub display_mode: DisplayMode,
    pub corner: Corner,
    pub duration_secs: f32,
    pub scale: f32,
    pub opacity: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub show_tier_bar: bool,
    pub show_partner: bool,
    pub show_small_changes: bool,
    pub show_event_hash: bool,
}

impl Default for TrackerSettings {
    fn default() -> Self {
        Self {
            display_mode: DisplayMode::OnChange,
            corner: Corner::BottomRight,
            duration_secs: 4.5,
            scale: 1.0,
            opacity: 0.90,
            offset_x: 36.0,
            offset_y: 140.0,
            show_tier_bar: true,
            show_partner: false,
            show_small_changes: false,
            show_event_hash: false,
        }
    }
}

/// Raw event emitted from the Win64 detours and processed safely on the script tick thread.
#[derive(Debug, Clone, Copy)]
pub struct RawProfileEvent {
    pub char_key: u32,
    pub event_id: u32,
    pub raw_delta: f32,
    /// `true` when `0x5b679b0` received a non-zero truncated integer delta (triggers vanilla popup).
    pub vanilla_popup: bool,
    /// `true` for the silent `0x943FC5F5` internal event: never displayed, but counted so a
    /// visible event in the same tick does not absorb its net delta.
    pub silent: bool,
    pub at: Instant,
}

#[derive(Debug, Clone, Copy)]
struct PendingCtor {
    char_key: u32,
    event_id: u32,
    delta: f32,
    at: Instant,
}

/// Lightweight pairing buffer shared between `hook_evt_ctor` (`0x5cc9fe0`) and
/// `hook_ui_trigger` (`0x5b679b0`).
#[derive(Debug, Default)]
pub struct HookBridge {
    pending: VecDeque<PendingCtor>,
    queue: VecDeque<RawProfileEvent>,
}

const MAX_RAW_QUEUE: usize = 64;

impl HookBridge {
    pub fn record_ctor(&mut self, char_key: u32, event_id: u32, delta: f32, now: Instant) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        self.prune_pending(now);
        if self.pending.len() >= MAX_PENDING_CTORS {
            self.pending.pop_front();
        }
        self.pending.push_back(PendingCtor {
            char_key,
            event_id,
            delta,
            at: now,
        });
    }

    pub fn record_ui_trigger(
        &mut self,
        char_key: u32,
        delta_i32: i32,
        event_id: u32,
        now: Instant,
    ) {
        self.prune_pending(now);

        let matched = self
            .pending
            .iter()
            .position(|p| p.char_key == char_key && p.event_id == event_id)
            .and_then(|idx| self.pending.remove(idx));

        let silent = event_id == SILENT_EVENT_ID;
        let (raw_delta, vanilla_popup) = match matched {
            Some(p) => (p.delta, !silent && delta_i32 != 0),
            None => {
                if delta_i32 == 0 {
                    return;
                }
                (delta_i32 as f32, !silent)
            }
        };

        if !raw_delta.is_finite() || raw_delta == 0.0 {
            return;
        }

        if self.queue.len() >= MAX_RAW_QUEUE {
            self.queue.pop_front();
        }
        self.queue.push_back(RawProfileEvent {
            char_key,
            event_id,
            raw_delta,
            vanilla_popup,
            silent,
            at: now,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty() && self.pending.is_empty()
    }

    pub fn drain_into(&mut self, out: &mut Vec<RawProfileEvent>) {
        out.extend(self.queue.drain(..));
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.queue.clear();
    }

    fn prune_pending(&mut self, now: Instant) {
        while let Some(front) = self.pending.front() {
            if now.saturating_duration_since(front.at) > PENDING_CTOR_TTL {
                self.pending.pop_front();
            } else {
                break;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaNote {
    None,
    CappedMax,
    CappedMin,
    LockedIrredeemable,
    NoEffect,
}

#[derive(Debug, Clone)]
pub struct FeedEntry {
    pub character: Option<Character>,
    pub event_id: u32,
    pub display_delta: f32,
    pub note: DeltaNote,
    pub tier_change: Option<(&'static str, &'static str)>,
    pub label: Option<String>,
    pub at: Instant,
}

#[derive(Debug, Clone, Copy)]
pub struct CharSnapshot {
    pub score: f32,
    pub cond: u32,
}

#[derive(Debug, Clone)]
pub struct RenderSnapshot {
    pub character: Character,
    pub score_snap: Option<CharSnapshot>,
    pub card_alpha: f32,
    pub entries: Vec<RenderEntry>,
}

#[derive(Debug, Clone)]
pub struct RenderEntry {
    pub delta_text: String,
    pub detail_text: String,
    pub is_positive: bool,
    pub is_zero_effect: bool,
    pub alpha: f32,
}

#[derive(Debug, Default)]
pub struct ProfileTracker {
    snapshots: [Option<CharSnapshot>; 2],
    active_char: Option<Character>,
    feed: VecDeque<FeedEntry>,
    peek_until: Option<Instant>,
    peek_started: Option<Instant>,
}

fn classify_zero_net(raw_delta: f32, after_snap: CharSnapshot) -> DeltaNote {
    if after_snap.cond == COND_IRREDEEMABLE {
        DeltaNote::LockedIrredeemable
    } else if raw_delta > 0.0 && after_snap.score >= SCORE_MAX - 0.05 {
        DeltaNote::CappedMax
    } else if raw_delta < 0.0 && after_snap.score <= SCORE_MIN + 0.05 {
        DeltaNote::CappedMin
    } else {
        DeltaNote::NoEffect
    }
}

impl ProfileTracker {
    /// Reset transient world state when entering loading screens or switching saves.
    pub fn reset_world(&mut self) {
        self.snapshots = [None, None];
        self.active_char = None;
        self.feed.clear();
        self.peek_until = None;
        self.peek_started = None;
    }

    pub fn set_active_character(&mut self, ch: Option<Character>) {
        self.active_char = ch;
    }

    /// Update live baseline score/cond without emitting a popup (used during steady polling).
    pub fn update_baseline(&mut self, ch: Character, score: f32, cond: u32) {
        if score.is_finite() {
            self.snapshots[ch.index()] = Some(CharSnapshot { score, cond });
        }
    }

    pub fn trigger_peek(&mut self, now: Instant, duration_secs: f32) {
        let dur = Duration::from_secs_f32(duration_secs.clamp(1.5, 15.0));
        self.peek_started = Some(now);
        self.peek_until = Some(now + dur);
    }

    /// Process a batch of drained hook events against fresh character snapshots.
    ///
    /// `fresh[0]` is Jason's current `(score, cond)` and `fresh[1]` is Lucia's.
    pub fn ingest_batch(
        &mut self,
        events: &[RawProfileEvent],
        fresh: [Option<CharSnapshot>; 2],
        settings: &TrackerSettings,
        labels: &EventLabels,
    ) {
        // Summarize per-character counts, signs, and last visible index across the batch.
        let mut counts = [0usize; 2];
        let mut all_pos = [true; 2];
        let mut all_neg = [true; 2];
        let mut last_visible_idx = [None::<usize>; 2];

        for (i, ev) in events.iter().enumerate() {
            let Some(ch) = Character::from_key(ev.char_key) else {
                continue;
            };
            let idx = ch.index();
            counts[idx] += 1;
            if ev.raw_delta <= 0.0 {
                all_pos[idx] = false;
            }
            if ev.raw_delta >= 0.0 {
                all_neg[idx] = false;
            }

            if self.event_is_visible(ev, Some(ch), settings) {
                last_visible_idx[idx] = Some(i);
            }
        }

        for (i, ev) in events.iter().enumerate() {
            let ch = Character::from_key(ev.char_key);
            if !self.event_is_visible(ev, ch, settings) {
                continue;
            }

            let mut display_delta = ev.raw_delta;
            let mut note = DeltaNote::None;
            let mut tier_change = None;

            if let Some(ev_ch) = ch {
                let idx = ev_ch.index();
                let before = self.snapshots[idx];
                let after = fresh[idx];
                if let (Some(before_snap), Some(after_snap)) = (before, after) {
                    let net = after_snap.score - before_snap.score;
                    let same_sign_batch = counts[idx] > 0 && (all_pos[idx] || all_neg[idx]);

                    if net.abs() < SCORE_EPS && (counts[idx] == 1 || same_sign_batch) {
                        note = classify_zero_net(ev.raw_delta, after_snap);
                    } else if counts[idx] == 1
                        && net.signum() == ev.raw_delta.signum()
                        && net.abs() < ev.raw_delta.abs() - SCORE_EPS
                    {
                        // Partial clamp (e.g. +2 applied at +9 -> +1, or drop clamped at -70 floor).
                        // Never inflate display_delta if |net| > |raw_delta| due to external edits.
                        display_delta = net;
                    }

                    // Attach any tier transition (including becoming Irredeemable) to the last
                    // visible event for this character in the batch so it is not duplicated.
                    if last_visible_idx[idx] == Some(i) {
                        let (before_tier, _) =
                            tier_name_and_color(before_snap.score, before_snap.cond);
                        let (after_tier, _) =
                            tier_name_and_color(after_snap.score, after_snap.cond);
                        if before_tier != after_tier {
                            tier_change = Some((before_tier, after_tier));
                        }
                    }
                }
            }

            let label = labels.get(ev.event_id).map(str::to_owned);
            self.feed.push_front(FeedEntry {
                character: ch,
                event_id: ev.event_id,
                display_delta,
                note,
                tier_change,
                label,
                at: ev.at,
            });
            while self.feed.len() > MAX_FEED_ENTRIES {
                self.feed.pop_back();
            }
        }

        // Advance stored baselines to the post-batch snapshots.
        for idx in 0..2 {
            if let Some(snap) = fresh[idx]
                && snap.score.is_finite()
            {
                self.snapshots[idx] = Some(snap);
            }
        }
    }

    fn event_is_visible(
        &self,
        ev: &RawProfileEvent,
        ch: Option<Character>,
        settings: &TrackerSettings,
    ) -> bool {
        if ev.silent || settings.display_mode == DisplayMode::Off {
            return false;
        }
        let is_active = match (ch, self.active_char) {
            (Some(ev_ch), Some(act)) => ev_ch == act,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if !is_active && !settings.show_partner {
            return false;
        }
        if !ev.vanilla_popup && !settings.show_small_changes {
            return false;
        }
        true
    }

    /// Prune expired feed entries and build a renderable snapshot for `overlay()`.
    pub fn build_render_snapshot(
        &mut self,
        now: Instant,
        settings: &TrackerSettings,
    ) -> Option<RenderSnapshot> {
        if settings.display_mode == DisplayMode::Off {
            return None;
        }

        let hold = settings.duration_secs.clamp(1.5, 15.0);
        let total_life = hold + FADE_OUT_SECS;

        self.feed
            .retain(|e| now.saturating_duration_since(e.at).as_secs_f32() < total_life);

        let peek_alpha = match (self.peek_started, self.peek_until) {
            (Some(started), Some(until)) => {
                if now < until {
                    let age = now.saturating_duration_since(started).as_secs_f32();
                    (age / FADE_IN_SECS).clamp(0.0, 1.0)
                } else {
                    let over = now.saturating_duration_since(until).as_secs_f32();
                    if over < FADE_OUT_SECS {
                        (1.0 - over / FADE_OUT_SECS).clamp(0.0, 1.0)
                    } else {
                        self.peek_started = None;
                        self.peek_until = None;
                        0.0
                    }
                }
            }
            _ => 0.0,
        };

        let mut entries = Vec::with_capacity(self.feed.len());
        let mut max_entry_alpha = 0.0_f32;
        for e in &self.feed {
            let age = now.saturating_duration_since(e.at).as_secs_f32();
            let alpha = entry_alpha(age, hold);
            if alpha <= 0.001 {
                continue;
            }
            max_entry_alpha = max_entry_alpha.max(alpha);

            let mut detail_parts: Vec<String> = Vec::new();
            if let Some(ev_ch) = e.character
                && self.active_char.is_some_and(|act| act != ev_ch)
            {
                detail_parts.push(ev_ch.name().to_owned());
            }
            if let Some(ref lbl) = e.label {
                detail_parts.push(lbl.clone());
            }
            if let Some((_, new_tier)) = e.tier_change {
                detail_parts.push(format!("-> {new_tier}"));
            }
            match e.note {
                DeltaNote::None => {}
                DeltaNote::CappedMax => detail_parts.push("(max)".to_owned()),
                DeltaNote::CappedMin => detail_parts.push("(min)".to_owned()),
                DeltaNote::LockedIrredeemable => detail_parts.push("(locked)".to_owned()),
                DeltaNote::NoEffect => detail_parts.push("(no change)".to_owned()),
            }
            if settings.show_event_hash {
                detail_parts.push(format!("0x{:08X}", e.event_id));
            }

            let is_zero_effect = e.note != DeltaNote::None;
            let delta_text = format_delta(e.display_delta);
            entries.push(RenderEntry {
                delta_text,
                detail_text: detail_parts.join(" "),
                is_positive: e.display_delta > 0.0,
                is_zero_effect,
                alpha,
            });
        }

        let card_alpha = match settings.display_mode {
            DisplayMode::AlwaysVisible => 1.0,
            DisplayMode::OnChange => max_entry_alpha.max(peek_alpha),
            DisplayMode::Off => 0.0,
        };
        if card_alpha <= 0.001 {
            return None;
        }

        let display_char = self
            .active_char
            .or_else(|| self.feed.front().and_then(|e| e.character))?;
        let score_snap = self.snapshots[display_char.index()];
        if score_snap.is_none() && entries.is_empty() {
            return None;
        }

        Some(RenderSnapshot {
            character: display_char,
            score_snap,
            card_alpha,
            entries,
        })
    }
}

pub fn entry_alpha(age_secs: f32, hold_secs: f32) -> f32 {
    if age_secs < 0.0 {
        return 0.0;
    }
    if age_secs < FADE_IN_SECS {
        (age_secs / FADE_IN_SECS).clamp(0.0, 1.0)
    } else if age_secs <= hold_secs {
        1.0
    } else {
        let out_age = age_secs - hold_secs;
        (1.0 - out_age / FADE_OUT_SECS).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_boundaries_match_title() {
        assert_eq!(tier_name_and_color(10.0, 0).0, "Professional");
        assert_eq!(tier_name_and_color(-10.9, 0).0, "Professional");
        assert_eq!(tier_name_and_color(-11.0, 0).0, "Hardened");
        assert_eq!(tier_name_and_color(-41.0, 0).0, "Ruthless");
        assert_eq!(tier_name_and_color(-71.0, 0).0, "Psychopathic");
        assert_eq!(tier_name_and_color(-100.0, 0).0, "Psychopathic");
        assert_eq!(
            tier_name_and_color(-5.0, COND_IRREDEEMABLE).0,
            "Irredeemable"
        );
    }

    #[test]
    fn formats_deltas_and_scores_cleanly_including_tier_edges() {
        assert_eq!(format_delta(-3.0), "-3");
        assert_eq!(format_delta(5.0), "+5");
        assert_eq!(format_delta(-1.5), "-1.5");
        assert_eq!(format_delta(0.5), "+0.5");
        assert_eq!(format_delta(-0.25), "-0.25");
        assert_eq!(format_delta(0.0), "0");
        assert_eq!(format_delta(f32::NAN), "0");

        assert_eq!(format_score(0.0), "0");
        assert_eq!(format_score(-0.01), "0");
        assert_eq!(format_score(4.0), "+4");
        assert_eq!(format_score(-38.0), "-38");
        assert_eq!(format_score(-38.5), "-38.5");
        // Must not round -10.96 or -10.996 to -11 (which is Hardened) while in Professional.
        assert_eq!(format_score(-10.96), "-10.96");
        assert_eq!(format_score(-10.996), "-10.99");
        assert_eq!(format_score(-40.96), "-40.96");
        assert_eq!(format_score(-40.996), "-40.99");
        assert_eq!(format_score(-70.96), "-70.96");
        assert_eq!(format_score(-11.0), "-11");
    }

    #[test]
    fn hook_bridge_pairs_exact_float_delta_and_marks_silent() {
        let mut bridge = HookBridge::default();
        let t0 = Instant::now();

        // Silent event is queued as silent (hidden from display, counted in batch).
        bridge.record_ctor(KEY_JASON, SILENT_EVENT_ID, -2.5, t0);
        bridge.record_ui_trigger(KEY_JASON, -2, SILENT_EVENT_ID, t0);

        // Normal fractional event: ctor has -1.5, ui_trigger has truncated -1.
        bridge.record_ctor(KEY_JASON, 0x1111_2222, -1.5, t0);
        bridge.record_ui_trigger(KEY_JASON, -1, 0x1111_2222, t0);

        // Sub-1.0 event: ctor has -0.5, ui_trigger has truncated 0 -> vanilla_popup = false.
        bridge.record_ctor(KEY_LUCIA, 0x3333_4444, -0.5, t0);
        bridge.record_ui_trigger(KEY_LUCIA, 0, 0x3333_4444, t0);

        // Unmatched ui_trigger falls back to integer delta.
        bridge.record_ui_trigger(KEY_JASON, -3, 0x5555_6666, t0);

        let mut out = Vec::new();
        bridge.drain_into(&mut out);
        assert_eq!(out.len(), 4);
        assert!(out[0].silent);
        assert!(!out[0].vanilla_popup);
        assert!((out[1].raw_delta - (-1.5)).abs() < 1e-5);
        assert!(out[1].vanilla_popup);
        assert!(!out[1].silent);
        assert!((out[2].raw_delta - (-0.5)).abs() < 1e-5);
        assert!(!out[2].vanilla_popup);
        assert!((out[3].raw_delta - (-3.0)).abs() < 1e-5);
        assert!(out[3].vanilla_popup);
    }

    #[test]
    fn tracker_filters_partner_and_small_changes_and_detects_tier_cross() {
        let mut tracker = ProfileTracker::default();
        let labels = EventLabels::parse("0xABCD0001 = Takedown");
        let settings = TrackerSettings::default();
        let t0 = Instant::now();

        tracker.set_active_character(Some(Character::Jason));
        tracker.update_baseline(Character::Jason, -10.0, 0);
        tracker.update_baseline(Character::Lucia, 0.0, 0);

        let events = vec![
            RawProfileEvent {
                char_key: KEY_LUCIA,
                event_id: 0x0000_0001,
                raw_delta: -2.0,
                vanilla_popup: true,
                silent: false,
                at: t0,
            },
            RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0x0000_0002,
                raw_delta: -0.5,
                vanilla_popup: false,
                silent: false,
                at: t0,
            },
            RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0xABCD_0001,
                raw_delta: -3.0,
                vanilla_popup: true,
                silent: false,
                at: t0,
            },
        ];
        let fresh = [
            Some(CharSnapshot {
                score: -13.5,
                cond: 0,
            }),
            Some(CharSnapshot {
                score: -2.0,
                cond: 0,
            }),
        ];

        tracker.ingest_batch(&events, fresh, &settings, &labels);
        let snap = tracker
            .build_render_snapshot(t0 + Duration::from_millis(500), &settings)
            .expect("render snapshot present");

        assert_eq!(snap.character, Character::Jason);
        assert!((snap.score_snap.unwrap().score - (-13.5)).abs() < 1e-5);
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].delta_text, "-3");
        assert!(snap.entries[0].detail_text.contains("Takedown"));
        assert!(snap.entries[0].detail_text.contains("-> Hardened"));
    }

    #[test]
    fn tracker_marks_title_floor_refusal_at_minus_70_and_minus_80() {
        let mut tracker = ProfileTracker::default();
        let labels = EventLabels::default();
        let settings = TrackerSettings::default();
        let t0 = Instant::now();

        tracker.set_active_character(Some(Character::Jason));
        tracker.update_baseline(Character::Jason, -70.0, 0);

        // At -70 floor: ordinary -3 event leaves score at -70 -> (no change).
        tracker.ingest_batch(
            &[RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0x1000_0001,
                raw_delta: -3.0,
                vanilla_popup: true,
                silent: false,
                at: t0,
            }],
            [
                Some(CharSnapshot {
                    score: -70.0,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap = tracker
            .build_render_snapshot(t0 + Duration::from_millis(300), &settings)
            .expect("floor snapshot");
        assert!(snap.entries[0].is_zero_effect);
        assert!(snap.entries[0].detail_text.contains("(no change)"));

        // Below floor at -80: ordinary -3 event leaves score at -80 -> (no change).
        tracker.update_baseline(Character::Jason, -80.0, 0);
        tracker.ingest_batch(
            &[RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0x1000_0002,
                raw_delta: -3.0,
                vanilla_popup: true,
                silent: false,
                at: t0 + Duration::from_millis(10),
            }],
            [
                Some(CharSnapshot {
                    score: -80.0,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap2 = tracker
            .build_render_snapshot(t0 + Duration::from_millis(350), &settings)
            .expect("below-floor snapshot");
        assert!(snap2.entries[0].is_zero_effect);
        assert!(snap2.entries[0].detail_text.contains("(no change)"));
    }

    #[test]
    fn tracker_marks_multi_event_batch_at_cap_and_avoids_duplicate_tier_callouts() {
        let mut tracker = ProfileTracker::default();
        let labels = EventLabels::default();
        let settings = TrackerSettings::default();
        let t0 = Instant::now();

        // Two +2 events in one tick while already at +10 cap -> both marked (max).
        tracker.set_active_character(Some(Character::Jason));
        tracker.update_baseline(Character::Jason, SCORE_MAX, 0);
        tracker.ingest_batch(
            &[
                RawProfileEvent {
                    char_key: KEY_JASON,
                    event_id: 0x2000_0001,
                    raw_delta: 2.0,
                    vanilla_popup: true,
                    silent: false,
                    at: t0,
                },
                RawProfileEvent {
                    char_key: KEY_JASON,
                    event_id: 0x2000_0002,
                    raw_delta: 2.0,
                    vanilla_popup: true,
                    silent: false,
                    at: t0,
                },
            ],
            [
                Some(CharSnapshot {
                    score: SCORE_MAX,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap = tracker
            .build_render_snapshot(t0 + Duration::from_millis(300), &settings)
            .expect("cap batch snapshot");
        assert_eq!(snap.entries.len(), 2);
        assert!(snap.entries[0].is_zero_effect && snap.entries[0].detail_text.contains("(max)"));
        assert!(snap.entries[1].is_zero_effect && snap.entries[1].detail_text.contains("(max)"));

        // Two -2 events crossing -11 in one tick -> only the newest/last event carries `-> Hardened`.
        tracker.reset_world();
        tracker.set_active_character(Some(Character::Jason));
        tracker.update_baseline(Character::Jason, -9.0, 0);
        tracker.ingest_batch(
            &[
                RawProfileEvent {
                    char_key: KEY_JASON,
                    event_id: 0x2000_0003,
                    raw_delta: -2.0,
                    vanilla_popup: true,
                    silent: false,
                    at: t0,
                },
                RawProfileEvent {
                    char_key: KEY_JASON,
                    event_id: 0x2000_0004,
                    raw_delta: -2.0,
                    vanilla_popup: true,
                    silent: false,
                    at: t0,
                },
            ],
            [
                Some(CharSnapshot {
                    score: -13.0,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap2 = tracker
            .build_render_snapshot(t0 + Duration::from_millis(300), &settings)
            .expect("tier cross batch");
        assert_eq!(snap2.entries.len(), 2);
        assert!(snap2.entries[0].detail_text.contains("-> Hardened"));
        assert!(!snap2.entries[1].detail_text.contains("-> Hardened"));
    }

    #[test]
    fn tracker_handles_irredeemable_transition_partial_clamp_and_no_inflation() {
        let mut tracker = ProfileTracker::default();
        let labels = EventLabels::default();
        let settings = TrackerSettings::default();
        let t0 = Instant::now();

        // Partial clamp: +2 applied at +9 -> +10 displays +1.
        tracker.set_active_character(Some(Character::Jason));
        tracker.update_baseline(Character::Jason, 9.0, 0);
        tracker.ingest_batch(
            &[RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0x3000_0001,
                raw_delta: 2.0,
                vanilla_popup: true,
                silent: false,
                at: t0,
            }],
            [
                Some(CharSnapshot {
                    score: 10.0,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap = tracker
            .build_render_snapshot(t0 + Duration::from_millis(300), &settings)
            .expect("partial clamp");
        assert_eq!(snap.entries[0].delta_text, "+1");
        assert!(!snap.entries[0].is_zero_effect);

        // External/stale baseline drift must NOT inflate raw_delta (-3 must not show as -23).
        tracker.update_baseline(Character::Jason, 0.0, 0);
        tracker.ingest_batch(
            &[RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0x3000_0002,
                raw_delta: -3.0,
                vanilla_popup: true,
                silent: false,
                at: t0 + Duration::from_millis(10),
            }],
            [
                Some(CharSnapshot {
                    score: -23.0,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap2 = tracker
            .build_render_snapshot(t0 + Duration::from_millis(350), &settings)
            .expect("no inflation");
        assert_eq!(snap2.entries[0].delta_text, "-3");

        // Transitioning into Irredeemable shows `-> Irredeemable`.
        tracker.update_baseline(Character::Jason, -95.0, 2);
        tracker.ingest_batch(
            &[RawProfileEvent {
                char_key: KEY_JASON,
                event_id: 0x3000_0003,
                raw_delta: -5.0,
                vanilla_popup: true,
                silent: false,
                at: t0 + Duration::from_millis(20),
            }],
            [
                Some(CharSnapshot {
                    score: -100.0,
                    cond: COND_IRREDEEMABLE,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap3 = tracker
            .build_render_snapshot(t0 + Duration::from_millis(400), &settings)
            .expect("irredeemable transition");
        assert!(snap3.entries[0].detail_text.contains("-> Irredeemable"));

        // Save reload clears active popups cleanly.
        tracker.reset_world();
        assert!(
            tracker
                .build_render_snapshot(t0 + Duration::from_millis(450), &settings)
                .is_none()
        );
    }

    #[test]
    fn silent_event_in_same_tick_does_not_distort_visible_delta() {
        let mut tracker = ProfileTracker::default();
        let labels = EventLabels::default();
        let settings = TrackerSettings::default();
        let t0 = Instant::now();

        tracker.set_active_character(Some(Character::Jason));
        tracker.update_baseline(Character::Jason, -20.0, 0);
        tracker.ingest_batch(
            &[
                RawProfileEvent {
                    char_key: KEY_JASON,
                    event_id: SILENT_EVENT_ID,
                    raw_delta: 2.0,
                    vanilla_popup: false,
                    silent: true,
                    at: t0,
                },
                RawProfileEvent {
                    char_key: KEY_JASON,
                    event_id: 0x4000_0001,
                    raw_delta: -3.0,
                    vanilla_popup: true,
                    silent: false,
                    at: t0,
                },
            ],
            [
                Some(CharSnapshot {
                    score: -21.0,
                    cond: 0,
                }),
                None,
            ],
            &settings,
            &labels,
        );
        let snap = tracker
            .build_render_snapshot(t0 + Duration::from_millis(300), &settings)
            .expect("silent + visible batch");
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].delta_text, "-3");
    }

    #[test]
    fn fade_curve_and_expiry_behave_smoothly() {
        assert!((entry_alpha(0.0, 4.5) - 0.0).abs() < 1e-5);
        assert!((entry_alpha(0.1, 4.5) - 0.5).abs() < 1e-5);
        assert!((entry_alpha(1.0, 4.5) - 1.0).abs() < 1e-5);
        assert!((entry_alpha(5.0, 4.5) - 0.5).abs() < 1e-5);
        assert!((entry_alpha(5.6, 4.5) - 0.0).abs() < 1e-5);
    }
}
