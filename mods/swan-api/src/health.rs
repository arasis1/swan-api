//! Status rows of the 11cd4438 default HUD. Only the shared RETURN helper
//! sees the engine's commands. Providers receive the SDK event and SDK draws.
use mod_api::{HealthHudEvent, client::hud_layout::GuiDraw};
use std::{cell::Cell, sync::RwLock};

/// Local data at native_health_hud RETURN. The event carries visual time,
/// health, regeneration, armor, food and mount hearts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Only a local camera can use the event's player as the viewed player.
    pub local_camera: bool,
    pub hidden: bool,
    pub can_hurt: bool,
    pub poisoned: bool,
    pub wither: bool,
    pub frozen: bool,
    pub toughness: Option<f64>,
    /// Local FoodData. This does not establish network synchronization.
    pub exhaustion: f32,
    pub peaceful: bool,
    pub natural_regeneration: Option<bool>,
    /// Stock origins from the bottom before jitter or provider reservations.
    pub health_height: i32,
    pub food_height: Option<i32>,
}

thread_local! {
    static CURRENT: Cell<Option<(usize, Frame)>> = const { Cell::new(None) };
    static LEFT: Cell<Option<i32>> = const { Cell::new(None) };
}

/// Lend a provider its actual mutable health origin, e.g. for a listener
/// taking &mut leftHeight. Only the callback winning this row can publish it.
pub fn with_health_left<T>(event: &HealthHudEvent<'_>, visit: impl FnOnce(&mut i32) -> T) -> Option<T> {
    let mut left = frame(event)?.health_height;
    let result = visit(&mut left);
    LEFT.set(Some(left));
    Some(result)
}

/// Only the original event's active/render callbacks and their listeners
/// can see this snapshot. Split-screen passes may share a tick.
pub fn frame(event: &HealthHudEvent<'_>) -> Option<Frame> {
    let (key, snapshot) = CURRENT.get()?;
    (key == std::ptr::from_ref(event).addr()).then_some(snapshot)
}

fn scoped<T>(entry: Option<(usize, Frame)>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<(usize, Frame)>, Option<i32>);
    impl Drop for Restore {
        fn drop(&mut self) { CURRENT.set(self.0); LEFT.set(self.1); }
    }
    let _restore = Restore(CURRENT.replace(entry), LEFT.take());
    f()
}

#[derive(Clone, Copy)]
pub struct Provider {
    pub id: &'static str,
    /// Lower values run first. Equal priorities retain registration order.
    pub order: i32,
    pub active: fn(&HealthHudEvent<'_>) -> bool,
    pub render: fn(&HealthHudEvent<'_>, &mut Rows<'_>),
}

static PROVIDERS: RwLock<Vec<Provider>> = RwLock::new(Vec::new());

pub fn register(provider: Provider) -> Result<(), &'static str> {
    if provider.id.is_empty() { return Err("empty HUD provider id") }
    let mut providers = PROVIDERS.write().map_err(|_| "HUD registry poisoned")?;
    if providers.iter().any(|p| p.id == provider.id) {
        return Err("duplicate HUD provider");
    }
    let index = providers.partition_point(|p| p.order <= provider.order);
    providers.insert(index, provider);
    Ok(())
}

/// A successful replacement cancels further replacements of this row.
/// An empty replacement explicitly suppresses the stock commands.
pub struct Row<'a> {
    original: &'a [GuiDraw],
    replacement: Option<Vec<GuiDraw>>,
    advance: Option<i32>,
}

impl<'a> Row<'a> {
    pub fn original(&self) -> &'a [GuiDraw] { self.original }
    pub fn claimed(&self) -> bool { self.replacement.is_some() }

    pub fn replace(&mut self, commands: Vec<GuiDraw>) -> bool {
        if self.claimed() { return false }
        self.replacement = Some(commands);
        true
    }

    /// A reservation is relative, signed and independent of draw count.
    /// Legacy replace() deliberately leaves the advance unknown.
    pub fn replace_reserved(&mut self, commands: Vec<GuiDraw>, advance: i32) -> bool {
        if !self.replace(commands) { return false }
        self.advance = Some(advance);
        true
    }

    fn emit(self, out: &mut Vec<GuiDraw>) {
        match self.replacement {
            Some(commands) => out.extend(commands),
            None => out.extend_from_slice(self.original),
        }
    }
}

pub struct Rows<'a> {
    pub armor: Row<'a>,
    pub hearts: Row<'a>,
    pub above_hearts: Vec<GuiDraw>,
    pub below_food: Vec<GuiDraw>,
    food: &'a [GuiDraw],
    pub above_food: Vec<GuiDraw>,
    pub extra: Vec<GuiDraw>,
    air: &'a [GuiDraw],
    after_health: Vec<fn(&HealthHudEvent<'_>, &mut Rows<'_>)>,
    armor_origin: Option<i32>,
    right_advance: i32,
}

impl Rows<'_> {
    /// Empty when mount hearts displace the food bar.
    pub fn food(&self) -> &[GuiDraw] { self.food }

    /// Run in provider order once all heart owners (including LOWEST) have
    /// completed. Food overlays queued earlier still paint around stock food.
    pub fn after_health(&mut self, draw: fn(&HealthHudEvent<'_>, &mut Rows<'_>)) {
        self.after_health.push(draw);
    }

    pub fn armor_left(&self) -> Option<i32> { self.armor_origin }

    pub fn after_armor_left(&self) -> Option<i32> {
        let delta = if self.armor.claimed() { self.armor.advance? }
            else if self.armor.original.is_empty() { 0 } else { 10 };
        self.armor_origin?.checked_add(delta)
    }

    /// Unmounted NeoForge food consumes 10px. Vehicle drawing is separate
    /// and the current snapshot does not report its actual reservation.
    pub fn after_food_right(&self, event: &HealthHudEvent<'_>) -> Option<i32> {
        if event.inputs.vehicle_hearts != 0 || self.food.is_empty() { return None }
        frame(event)?.food_height?.checked_add(10)?.checked_add(self.right_advance)
    }

    pub fn reserve_right(&mut self, pixels: i32) {
        self.right_advance += pixels;
    }

    fn resolve_armor(&mut self, event: &HealthHudEvent<'_>) {
        self.armor_origin = if self.hearts.claimed() {
            frame(event).and_then(|f| f.health_height.checked_add(self.hearts.advance?))
        } else {
            // 11cd4438 stock armor is level, unlike jittering heart sprites.
            // Its Y already includes the renderer's remembered health.
            match self.armor.original.first() {
                Some(GuiDraw::Sprite { y, .. }) if self.armor.original.iter()
                    .all(|d| matches!(d, GuiDraw::Sprite { y: other, .. } if other == y))
                    => event.hi.checked_sub(*y),
                _ => None,
            }
        };
    }

    fn finish(mut self, event: &HealthHudEvent<'_>) -> Option<Vec<GuiDraw>> {
        if self.right_advance == 0 && !self.armor.claimed() && !self.hearts.claimed() && self.above_hearts.is_empty()
            && self.below_food.is_empty() && self.above_food.is_empty() && self.extra.is_empty()
        {
            return None;
        }
        let mut out = Vec::new();
        if self.hearts.advance.is_some() || self.armor.advance.is_some() {
            if !self.armor.claimed() && self.hearts.advance.is_some()
                && let Some(origin) = self.armor_origin
            {
                let mut armor = self.armor.original.to_vec();
                for d in &mut armor {
                    if let GuiDraw::Sprite { y, .. } = d { *y = event.hi - origin }
                }
                self.armor.replacement = Some(armor);
            }
            self.hearts.emit(&mut out);
            out.extend(self.above_hearts);
            self.armor.emit(&mut out);
        } else {
            self.armor.emit(&mut out);
            self.hearts.emit(&mut out);
            out.extend(self.above_hearts);
        }
        out.extend(self.below_food);
        out.extend_from_slice(self.food);
        out.extend(self.above_food);
        out.extend(self.extra);
        let start = out.len();
        out.extend_from_slice(self.air);
        for draw in &mut out[start..] {
            if let GuiDraw::Sprite { y, .. } = draw { *y -= self.right_advance }
        }
        Some(out)
    }
}

// Exact names from HealthHud::layout_into_with_heart_blink and heart().
// Excludes the separate vehicle layer. Position is not a row discriminator.
fn group(command: &GuiDraw) -> Option<usize> {
    let GuiDraw::Sprite { sprite, .. } = command else { return None };
    match sprite.as_ref() {
        "hud/armor_empty" | "hud/armor_half" | "hud/armor_full" => Some(0),
        "hud/food_empty" | "hud/food_half" | "hud/food_full" |
        "hud/food_empty_hunger" | "hud/food_half_hunger" | "hud/food_full_hunger" => Some(2),
        "hud/air" | "hud/air_bursting" | "hud/air_empty" => Some(3),
        name => {
            let heart = name.strip_prefix("hud/heart/")?;
            let heart = heart.strip_suffix("_blinking").unwrap_or(heart);
            if matches!(heart, "container" | "container_hardcore") { return Some(1) }
            let shape = match heart.split_once('_') {
                Some(("absorbing" | "poisoned" | "withered" | "frozen", rest)) => rest,
                _ => heart,
            };
            matches!(shape, "half" | "full" | "hardcore_half" | "hardcore_full").then_some(1)
        }
    }
}

fn split(stock: &[GuiDraw]) -> Option<Rows<'_>> {
    let mut counts = [0usize; 4];
    let mut previous = 0;
    for command in stock {
        let index = group(command)?;
        if index < previous { return None }
        counts[index] += 1;
        previous = index;
    }
    let (armor, rest) = stock.split_at(counts[0]);
    let (hearts, rest) = rest.split_at(counts[1]);
    let (food, air) = rest.split_at(counts[2]);
    Some(Rows {
        armor: Row { original: armor, replacement: None, advance: None },
        hearts: Row { original: hearts, replacement: None, advance: None },
        after_health: Vec::new(), armor_origin: None, right_advance: 0,
        above_hearts: Vec::new(), below_food: Vec::new(), food,
        above_food: Vec::new(), extra: Vec::new(), air,
    })
}

#[doc(hidden)]
pub struct Active {
    providers: Vec<Provider>,
    snapshot: Option<(usize, Frame)>,
}

/// Snapshot before calling providers. Never hold the registry lock through callbacks.
#[doc(hidden)]
pub fn __begin(event: &HealthHudEvent<'_>) -> Option<Active> {
    let providers = PROVIDERS.read().ok()?.clone();
    select(event, providers, None)
}

#[doc(hidden)]
pub fn __begin_with_frame(event: &HealthHudEvent<'_>, read: impl FnOnce() -> Option<Frame>) -> Option<Active> {
    let providers = PROVIDERS.read().ok()?.clone();
    if providers.is_empty() { return None }
    select(event, providers, Some(read()?))
}

fn select(event: &HealthHudEvent<'_>, mut providers: Vec<Provider>, snapshot: Option<Frame>) -> Option<Active> {
    let snapshot = snapshot.map(|s| (std::ptr::from_ref(event).addr(), s));
    scoped(snapshot, || providers.retain(|p| (p.active)(event)));
    (!providers.is_empty()).then_some(Active { providers, snapshot })
}

impl Active {
    /// None means retain the already computed engine rows, never lay out twice.
    pub fn compose(self, event: &HealthHudEvent<'_>, stock: &[GuiDraw]) -> Option<Vec<GuiDraw>> {
        if self.snapshot.is_some_and(|(key, _)| key != std::ptr::from_ref(event).addr()) {
            return None;
        }
        let mut rows = split(stock)?;
        scoped(self.snapshot, || {
            for provider in self.providers {
                LEFT.set(None);
                let open = !rows.hearts.claimed();
                (provider.render)(event, &mut rows);
                if open && rows.hearts.claimed() && rows.hearts.advance.is_none()
                    && let Some(left) = LEFT.take()
                    && let Some(snapshot) = frame(event)
                {
                    rows.hearts.advance = left.checked_sub(snapshot.health_height);
                }
            }
            rows.resolve_armor(event);
            for draw in std::mem::take(&mut rows.after_health) {
                draw(event, &mut rows);
            }
        });
        rows.finish(event)
    }
}
