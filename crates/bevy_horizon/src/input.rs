use bevy_app::{App, Plugin, PreStartup, PreUpdate};
use bevy_ecs::message::MessageWriter;
use bevy_ecs::prelude::*;
use bevy_input::gamepad::{
    GamepadAxis, GamepadButton, GamepadConnection, GamepadConnectionEvent,
    RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
};

pub struct HorizonInputPlugin;

/// Most players HID can track at once (`HidNpadIdType_No1`..`No8`); [`HorizonInputConfig`]
/// clamps `max_players` to this.
pub const MAX_PLAYERS: usize = 8;

/// How many controllers the game reads, and how detached Joy-Cons are assigned. Insert it before
/// `HorizonPlugin` to change the defaults; it is read once, on the first input poll.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct HorizonInputConfig {
    /// Player slots HID offers, 1..=[`MAX_PLAYERS`]. Player 1 also reads the handheld Joy-Con.
    pub max_players: u8,
    /// Each detached Joy-Con is its own player, held sideways, instead of a pair being one.
    pub single_joycons: bool,
}

impl Default for HorizonInputConfig {
    fn default() -> Self {
        Self { max_players: 4, single_joycons: false }
    }
}

/// libnx's `HidNpadButton` bits (switch/services/hid.h) for the buttons in [`RawPad::buttons`].
pub mod npad_button {
    pub const A: u64 = 1 << 0;
    pub const B: u64 = 1 << 1;
    pub const X: u64 = 1 << 2;
    pub const Y: u64 = 1 << 3;
    pub const STICK_L: u64 = 1 << 4;
    pub const STICK_R: u64 = 1 << 5;
    pub const L: u64 = 1 << 6;
    pub const R: u64 = 1 << 7;
    pub const ZL: u64 = 1 << 8;
    pub const ZR: u64 = 1 << 9;
    pub const PLUS: u64 = 1 << 10;
    pub const MINUS: u64 = 1 << 11;
    pub const LEFT: u64 = 1 << 12;
    pub const UP: u64 = 1 << 13;
    pub const RIGHT: u64 = 1 << 14;
    pub const DOWN: u64 = 1 << 15;
    pub const LEFT_SL: u64 = 1 << 24;
    pub const LEFT_SR: u64 = 1 << 25;
    pub const RIGHT_SL: u64 = 1 << 26;
    pub const RIGHT_SR: u64 = 1 << 27;
}

/// libnx's `HidNpadStyleTag` bits (switch/services/hid.h) for [`RawPad::style_set`].
pub mod npad_style {
    pub const FULL_KEY: u32 = 1 << 0;
    pub const HANDHELD: u32 = 1 << 1;
    pub const JOY_DUAL: u32 = 1 << 2;
    pub const JOY_LEFT: u32 = 1 << 3;
    pub const JOY_RIGHT: u32 = 1 << 4;
    /// `HidNpadStyleSet_NpadStandard`: all five above.
    pub const STANDARD: u32 = FULL_KEY | HANDHELD | JOY_DUAL | JOY_LEFT | JOY_RIGHT;
}

/// The Bevy button for one [`npad_button`] bit on a controller of style `style_set`, or `None`
/// for a bit the gamepad does not report.
///
/// A single Joy-Con held sideways is mapped by where its buttons sit sideways (left Joy-Con:
/// the arrow buttons; right Joy-Con: A, B, X, Y turned a quarter), and its SL and SR become the
/// shoulder buttons. A right Joy-Con's stick click is `LeftThumb`, matching its stick.
pub fn gamepad_button(style_set: u32, bit: u64) -> Option<GamepadButton> {
    use GamepadButton as G;
    use npad_button as nb;
    if style_set == npad_style::JOY_LEFT {
        match bit {
            nb::LEFT => return Some(G::South),
            nb::DOWN => return Some(G::East),
            nb::UP => return Some(G::West),
            nb::RIGHT => return Some(G::North),
            nb::LEFT_SL => return Some(G::LeftTrigger),
            nb::LEFT_SR => return Some(G::RightTrigger),
            _ => {}
        }
    }
    if style_set == npad_style::JOY_RIGHT {
        match bit {
            nb::A => return Some(G::South),
            nb::X => return Some(G::East),
            nb::B => return Some(G::West),
            nb::Y => return Some(G::North),
            // Its only stick is read as the left stick (see `gamepad_sticks`).
            nb::STICK_R => return Some(G::LeftThumb),
            nb::RIGHT_SL => return Some(G::LeftTrigger),
            nb::RIGHT_SR => return Some(G::RightTrigger),
            _ => {}
        }
    }
    Some(match bit {
        nb::A => G::East,  // Nintendo A is East
        nb::B => G::South, // Nintendo B is South
        nb::X => G::North, // Nintendo X is North
        nb::Y => G::West,  // Nintendo Y is West
        nb::L => G::LeftTrigger,
        nb::R => G::RightTrigger,
        nb::ZL => G::LeftTrigger2,
        nb::ZR => G::RightTrigger2,
        nb::PLUS => G::Start,
        nb::MINUS => G::Select,
        nb::UP => G::DPadUp,
        nb::DOWN => G::DPadDown,
        nb::LEFT => G::DPadLeft,
        nb::RIGHT => G::DPadRight,
        nb::STICK_L => G::LeftThumb,
        nb::STICK_R => G::RightThumb,
        _ => return None,
    })
}

/// The Bevy button events (button, value) for a controller going from `prev_buttons` read under
/// `prev_style` to `buttons` read under `style_set`.
///
/// When the style changed, every previously held button is released under the style it was
/// pressed with, and every currently held one is pressed anew under the new style, so a button
/// never stays held under a mapping the controller no longer has.
pub fn button_changes(
    prev_style: u32,
    prev_buttons: u64,
    style_set: u32,
    buttons: u64,
) -> Vec<(GamepadButton, f32)> {
    let bits = |mask: u64| (0..64).map(|n| 1u64 << n).filter(move |bit| mask & bit != 0);
    if prev_style != style_set {
        let releases = bits(prev_buttons)
            .filter_map(|bit| gamepad_button(prev_style, bit))
            .map(|button| (button, 0.0));
        let presses =
            bits(buttons).filter_map(|bit| gamepad_button(style_set, bit)).map(|button| (button, 1.0));
        return releases.chain(presses).collect();
    }
    bits(buttons ^ prev_buttons)
        .filter_map(|bit| {
            let value = if buttons & bit != 0 { 1.0 } else { 0.0 };
            gamepad_button(style_set, bit).map(|button| (button, value))
        })
        .collect()
}

/// The controller's sticks as the gamepad's `[left, right]`, each `[x, y]`. A single right
/// Joy-Con's only stick is its right one; it becomes the left stick, the one a player moves with.
pub fn gamepad_sticks(style_set: u32, sticks: [[i32; 2]; 2]) -> [[i32; 2]; 2] {
    if style_set == npad_style::JOY_RIGHT { [sticks[1], [0, 0]] } else { sticks }
}

/// Player 1's controller as libnx read it this frame, for a game with its own input layer
/// instead of Bevy's gamepad (Skate 3 reads XInput state on Windows, for example).
/// The plugin's PreUpdate system refreshes it before `InputSystems`; until then, off Horizon, and
/// with no controller connected it is all zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawPad {
    /// [`npad_button`] bits held down.
    pub buttons: u64,
    /// Left then right stick as the controller reports them (a right Joy-Con's stick is the
    /// right one), `[x, y]`, each -32767..=32767, with +y up.
    pub sticks: [[i32; 2]; 2],
    /// libnx's `HidNpadStyleTag` bits for the controller ([`npad_style`]): 0 when none is
    /// connected.
    pub style_set: u32,
}

static RAW_PAD: std::sync::Mutex<RawPad> =
    std::sync::Mutex::new(RawPad { buttons: 0, sticks: [[0; 2]; 2], style_set: 0 });

/// Returns [`RawPad`]: player 1's controller from this frame's read.
pub fn raw_pad() -> RawPad {
    *RAW_PAD.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Resource, Default)]
pub struct HorizonGamepadState {
    /// Player 1's gamepad, connected from startup.
    pub entity: Option<Entity>,
    /// One gamepad per player slot; index 0 is [`Self::entity`]. Players 2 and up get theirs the
    /// first time a controller is read in their slot.
    pub players: [Option<Entity>; MAX_PLAYERS],
    #[cfg(target_os = "horizon")]
    slots: [SlotState; MAX_PLAYERS],
}

#[cfg(target_os = "horizon")]
#[derive(Default)]
struct SlotState {
    connected: bool,
    last_buttons: u64,
    /// The style `last_buttons` was mapped under.
    buttons_style: u32,
    /// Left x, left y, right x, right y.
    last_axes: [f32; 4],
    last_style_set: u32,
    seen_buttons: bool,
}

impl Plugin for HorizonInputPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HorizonGamepadState>();
        app.init_resource::<HorizonInputConfig>();
        app.add_systems(PreStartup, setup_horizon_gamepad);
        // Like bevy_gilrs: raw events written before InputSystems are in this frame's input.
        #[cfg(target_os = "horizon")]
        app.add_systems(PreUpdate, poll_horizon_input.before(bevy_input::InputSystems));
    }
}

fn connect(
    entity: Entity,
    player: usize,
    events: &mut MessageWriter<RawGamepadEvent>,
    conn_events: &mut MessageWriter<GamepadConnectionEvent>,
) {
    let event = GamepadConnectionEvent::new(
        entity,
        GamepadConnection::Connected {
            name: format!("Nintendo Switch Controller {}", player + 1),
            vendor_id: Some(0x057e),
            product_id: Some(0x2009),
        },
    );
    events.write(event.clone().into());
    conn_events.write(event);
}

fn setup_horizon_gamepad(
    mut commands: Commands,
    mut state: ResMut<HorizonGamepadState>,
    mut events: MessageWriter<RawGamepadEvent>,
    mut conn_events: MessageWriter<GamepadConnectionEvent>,
) {
    let entity = commands.spawn_empty().id();
    state.entity = Some(entity);
    state.players[0] = Some(entity);
    #[cfg(target_os = "horizon")]
    {
        state.slots[0].connected = true;
    }
    connect(entity, 0, &mut events, &mut conn_events);
}

#[cfg(target_os = "horizon")]
mod hid_ffi {
    #[repr(C)]
    #[derive(Default, Copy, Clone, Debug)]
    pub struct HidAnalogStickState {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone, Debug)]
    pub struct PadState {
        pub id_mask: u8,
        pub active_id_mask: u8,
        pub read_handheld: bool,
        pub active_handheld: bool,
        pub style_set: u32,
        pub attributes: u32,
        pub _pad: u32,
        pub buttons_cur: u64,
        pub buttons_old: u64,
        pub sticks: [HidAnalogStickState; 2],
        pub gc_triggers: [u32; 2],
    }

    const _: () = {
        assert!(core::mem::size_of::<PadState>() == 56);
        assert!(core::mem::align_of::<PadState>() == 8);
        assert!(core::mem::offset_of!(PadState, buttons_cur) == 16);
        assert!(core::mem::offset_of!(PadState, buttons_old) == 24);
        assert!(core::mem::offset_of!(PadState, sticks) == 32);
        assert!(core::mem::offset_of!(PadState, gc_triggers) == 48);
    };

    pub const EMPTY: PadState = PadState {
        id_mask: 0,
        active_id_mask: 0,
        read_handheld: false,
        active_handheld: false,
        style_set: 0,
        attributes: 0,
        _pad: 0,
        buttons_cur: 0,
        buttons_old: 0,
        sticks: [HidAnalogStickState { x: 0, y: 0 }; 2],
        gc_triggers: [0; 2],
    };

    unsafe extern "C" {
        pub fn padConfigureInput(max_players: u32, style_set: u32);
        pub fn padInitializeWithMask(state: *mut PadState, pad_mask: u64);
        pub fn padUpdate(state: *mut PadState);
        pub fn hidSetNpadJoyHoldType(hold_type: u32) -> u32;
        pub fn hidSetNpadJoyAssignmentModeSingleByDefault(id: u32) -> u32;
    }

    /// libnx `HidNpadJoyHoldType_Horizontal`.
    pub const JOY_HOLD_HORIZONTAL: u32 = 1;
    /// libnx `HidNpadIdType_Handheld`, as a bit of `padInitializeWithMask`'s mask.
    pub const HANDHELD_ID_BIT: u64 = 1 << 32;
}

#[cfg(target_os = "horizon")]
fn configure_hid(config: &HorizonInputConfig, pads: &mut [hid_ffi::PadState]) {
    let players = pads.len();
    unsafe {
        // libnx's pad API needs this first: it runs hidInitializeNpad and tells HID which
        // players and controller styles the app supports.
        hid_ffi::padConfigureInput(players as u32, npad_style::STANDARD);
        if config.single_joycons {
            let rc = hid_ffi::hidSetNpadJoyHoldType(hid_ffi::JOY_HOLD_HORIZONTAL);
            if rc != 0 {
                tracing::warn!("[Input] hidSetNpadJoyHoldType(Horizontal) failed: {rc:#x}");
            }
            for id in 0..players as u32 {
                let rc = hid_ffi::hidSetNpadJoyAssignmentModeSingleByDefault(id);
                if rc != 0 {
                    tracing::warn!("[Input] single Joy-Con mode for player {} failed: {rc:#x}", id + 1);
                }
            }
        }
        for (i, pad) in pads.iter_mut().enumerate() {
            // Player 1 also reads the handheld Joy-Con, like padInitializeDefault.
            let mask = if i == 0 { 1u64 | hid_ffi::HANDHELD_ID_BIT } else { 1u64 << i };
            hid_ffi::padInitializeWithMask(pad, mask);
        }
    }
    tracing::info!(
        "[Input] HID configured: {players} players, standard controllers, single Joy-Cons {}",
        if config.single_joycons { "on (held sideways)" } else { "off" }
    );
}

#[cfg(target_os = "horizon")]
fn poll_horizon_input(
    mut commands: Commands,
    config: Res<HorizonInputConfig>,
    mut state: ResMut<HorizonGamepadState>,
    mut events: MessageWriter<RawGamepadEvent>,
    mut conn_events: MessageWriter<GamepadConnectionEvent>,
    mut button_events: MessageWriter<RawGamepadButtonChangedEvent>,
    mut axis_events: MessageWriter<RawGamepadAxisChangedEvent>,
) {
    static mut NX_PADS: [hid_ffi::PadState; MAX_PLAYERS] = [hid_ffi::EMPTY; MAX_PLAYERS];
    static PLAYERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    // SAFETY: only this system touches NX_PADS, and Bevy never runs it twice at once.
    let all_pads = unsafe { &mut *std::ptr::addr_of_mut!(NX_PADS) };
    let players = *PLAYERS.get_or_init(|| {
        let players = usize::from(config.max_players).clamp(1, MAX_PLAYERS);
        configure_hid(&config, &mut all_pads[..players]);
        players
    });

    for (i, nx_pad) in all_pads.iter_mut().take(players).enumerate() {
        unsafe { hid_ffi::padUpdate(nx_pad) };
        let style_set = nx_pad.style_set;
        let buttons = nx_pad.buttons_cur;
        let raw_sticks =
            [[nx_pad.sticks[0].x, nx_pad.sticks[0].y], [nx_pad.sticks[1].x, nx_pad.sticks[1].y]];
        let sticks = gamepad_sticks(style_set, raw_sticks);
        if i == 0 {
            *RAW_PAD.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                RawPad { buttons, sticks: raw_sticks, style_set };
        }

        let slot = &mut state.slots[i];
        if style_set != slot.last_style_set {
            tracing::info!(
                "[Input] player {} controller styles now {style_set:#x} (0 = none, 0x1 = Pro Controller, 0x2 = handheld, 0x4 = dual Joy-Con, 0x8 = left Joy-Con, 0x10 = right Joy-Con)",
                i + 1
            );
            slot.last_style_set = style_set;
        }
        if buttons != 0 && !slot.seen_buttons {
            tracing::info!("[Input] player {} first button press (buttons {buttons:#x})", i + 1);
            slot.seen_buttons = true;
        }

        // Player 1 stays connected; the others come and go with their controller.
        if i > 0 {
            let present = style_set != 0;
            if present && !state.slots[i].connected {
                let entity = *state.players[i].get_or_insert_with(|| commands.spawn_empty().id());
                connect(entity, i, &mut events, &mut conn_events);
                state.slots[i] = SlotState {
                    connected: true,
                    last_style_set: style_set,
                    seen_buttons: buttons != 0,
                    ..SlotState::default()
                };
            } else if !present && state.slots[i].connected {
                state.slots[i].connected = false;
                if let Some(entity) = state.players[i] {
                    let event = GamepadConnectionEvent::new(entity, GamepadConnection::Disconnected);
                    events.write(event.clone().into());
                    conn_events.write(event);
                }
            }
            if !state.slots[i].connected {
                continue;
            }
        }
        let Some(gamepad) = state.players[i] else { continue };
        let slot = &mut state.slots[i];

        for (button, value) in
            button_changes(slot.buttons_style, slot.last_buttons, style_set, buttons)
        {
            let ev = RawGamepadButtonChangedEvent::new(gamepad, button, value);
            events.write(ev.into());
            button_events.write(ev);
        }
        slot.last_buttons = buttons;
        slot.buttons_style = style_set;

        // Clamp and scale [-32768, 32767] -> [-1.0, 1.0].
        let axes = [
            (GamepadAxis::LeftStickX, sticks[0][0]),
            (GamepadAxis::LeftStickY, sticks[0][1]),
            (GamepadAxis::RightStickX, sticks[1][0]),
            (GamepadAxis::RightStickY, sticks[1][1]),
        ];
        for (n, (axis, raw)) in axes.into_iter().enumerate() {
            let value = (raw as f32 / 32767.0).clamp(-1.0, 1.0);
            if (value - slot.last_axes[n]).abs() > 0.01 {
                let ev = RawGamepadAxisChangedEvent::new(gamepad, axis, value);
                events.write(ev.into());
                axis_events.write(ev);
                slot.last_axes[n] = value;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GamepadButton as G;
    use npad_button as nb;

    #[test]
    fn full_controllers_keep_nintendo_positions() {
        for style in [npad_style::FULL_KEY, npad_style::HANDHELD, npad_style::JOY_DUAL] {
            assert_eq!(gamepad_button(style, nb::A), Some(G::East));
            assert_eq!(gamepad_button(style, nb::B), Some(G::South));
            assert_eq!(gamepad_button(style, nb::LEFT), Some(G::DPadLeft));
            assert_eq!(gamepad_button(style, nb::LEFT_SL), None);
        }
    }

    #[test]
    fn sideways_left_joycon_arrows_are_face_buttons() {
        let s = npad_style::JOY_LEFT;
        assert_eq!(gamepad_button(s, nb::LEFT), Some(G::South));
        assert_eq!(gamepad_button(s, nb::DOWN), Some(G::East));
        assert_eq!(gamepad_button(s, nb::UP), Some(G::West));
        assert_eq!(gamepad_button(s, nb::RIGHT), Some(G::North));
        assert_eq!(gamepad_button(s, nb::LEFT_SL), Some(G::LeftTrigger));
        assert_eq!(gamepad_button(s, nb::MINUS), Some(G::Select));
    }

    #[test]
    fn sideways_right_joycon_face_buttons_turn_a_quarter() {
        let s = npad_style::JOY_RIGHT;
        assert_eq!(gamepad_button(s, nb::A), Some(G::South));
        assert_eq!(gamepad_button(s, nb::X), Some(G::East));
        assert_eq!(gamepad_button(s, nb::B), Some(G::West));
        assert_eq!(gamepad_button(s, nb::Y), Some(G::North));
        assert_eq!(gamepad_button(s, nb::RIGHT_SR), Some(G::RightTrigger));
        assert_eq!(gamepad_button(s, nb::PLUS), Some(G::Start));
    }

    #[test]
    fn right_joycon_stick_is_the_left_stick() {
        let sticks = [[1, 2], [3, 4]];
        assert_eq!(gamepad_sticks(npad_style::JOY_RIGHT, sticks), [[3, 4], [0, 0]]);
        assert_eq!(gamepad_sticks(npad_style::JOY_LEFT, sticks), sticks);
        assert_eq!(gamepad_sticks(npad_style::FULL_KEY, sticks), sticks);
    }

    #[test]
    fn right_joycon_stick_click_follows_its_stick() {
        assert_eq!(gamepad_button(npad_style::JOY_RIGHT, nb::STICK_R), Some(G::LeftThumb));
        assert_eq!(gamepad_button(npad_style::JOY_LEFT, nb::STICK_L), Some(G::LeftThumb));
        assert_eq!(gamepad_button(npad_style::JOY_DUAL, nb::STICK_R), Some(G::RightThumb));
    }

    #[test]
    fn unchanged_style_reports_only_changed_bits() {
        let s = npad_style::FULL_KEY;
        assert_eq!(button_changes(s, nb::A, s, nb::A | nb::B), vec![(G::South, 1.0)]);
        assert_eq!(button_changes(s, nb::A | nb::B, s, nb::B), vec![(G::East, 0.0)]);
        assert_eq!(button_changes(s, nb::A, s, nb::A), vec![]);
    }

    #[test]
    fn style_change_releases_under_the_old_mapping() {
        // LEFT held as South on a left Joy-Con; the controller becomes a full one.
        let changes =
            button_changes(npad_style::JOY_LEFT, nb::LEFT, npad_style::FULL_KEY, nb::LEFT);
        assert_eq!(changes, vec![(G::South, 0.0), (G::DPadLeft, 1.0)]);
    }

    #[test]
    fn style_change_to_none_releases_everything() {
        let changes = button_changes(npad_style::FULL_KEY, nb::A | nb::PLUS, 0, 0);
        assert_eq!(changes, vec![(G::East, 0.0), (G::Start, 0.0)]);
    }

    #[test]
    fn default_config_reads_four_players_with_joycon_pairs() {
        assert_eq!(
            HorizonInputConfig::default(),
            HorizonInputConfig { max_players: 4, single_joycons: false }
        );
    }
}
