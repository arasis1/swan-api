//! Client-side Curios tooltips and inventory screen button (`curios-client.toml`).
use crate::{
    attributes,
    config::{self, ButtonCorner},
    menu::{OPEN_CHANNEL, format_slot_name},
    sync,
};
use mod_api::{
    AttributeOperation, ClientHost, Flow, ItemTooltipEvent, PayloadBytes, PayloadId,
    ScreenMouseButtonPressedPreEvent, ScreenRenderPostEvent, ScreenView, Text,
    text::TextContent,
};

const BUTTON_SIZE: f32 = 10.0;

pub fn button_rect(screen: &ScreenView<'_>) -> Option<[f32; 4]> {
    button_rect_for(
        screen.id,
        screen.menu.is_some(),
        screen.title.is_some(),
        screen.rect,
    )
}

pub fn button_rect_for(
    screen_id: &str,
    has_menu: bool,
    has_title: bool,
    rect: [f32; 4],
) -> Option<[f32; 4]> {
    let cfg = config::client();
    if !cfg.enable_button {
        return None;
    }
    let creative = match screen_id {
        "inventory" if !has_menu && !has_title => false,
        "creative" if !has_menu => true,
        _ => return None,
    };
    if sync::client_data().player_slots.is_empty() {
        return None;
    }
    let [sx, sy, _, _] = rect;
    let (dx, dy) = if creative {
        (
            cfg.creative_button_x_offset as f32,
            cfg.creative_button_y_offset as f32,
        )
    } else {
        (cfg.button_x_offset as f32, cfg.button_y_offset as f32)
    };
    let (bx, by) = if creative {
        match cfg.button_corner {
            ButtonCorner::TopLeft => (sx + 73.0 + dx, sy + 7.0 + dy),
            ButtonCorner::TopRight => (sx + 95.0 + dx, sy + 7.0 + dy),
            ButtonCorner::BottomLeft => (sx + 73.0 + dx, sy + 38.0 + dy),
            ButtonCorner::BottomRight => (sx + 95.0 + dx, sy + 38.0 + dy),
        }
    } else {
        match cfg.button_corner {
            ButtonCorner::TopLeft => (sx + 26.0 + dx, sy + 14.0 + dy),
            ButtonCorner::TopRight => (sx + 63.0 + dx, sy + 14.0 + dy),
            ButtonCorner::BottomLeft => (sx + 26.0 + dx, sy + 66.0 + dy),
            ButtonCorner::BottomRight => (sx + 63.0 + dx, sy + 66.0 + dy),
        }
    };
    Some([bx, by, BUTTON_SIZE, BUTTON_SIZE])
}

fn contains(rect: [f32; 4], point: [f32; 2]) -> bool {
    point[0] >= rect[0]
        && point[0] < rect[0] + rect[2]
        && point[1] >= rect[1]
        && point[1] < rect[1] + rect[3]
}

pub fn screen_render_post(host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    let Some(rect) = button_rect(&event.screen) else {
        return;
    };
    let [x, y, w, h] = rect;
    let hovered = contains(rect, event.screen.mouse);
    let border = if hovered { 0xffffffff } else { 0xff555555 };
    let fill = if hovered { 0xff3b709c } else { 0xff2b4f6e };
    event.draw.fill([x, y, w, h], border);
    event.draw.fill([x + 1.0, y + 1.0, w - 2.0, h - 2.0], fill);
    // Small ring emblem inside the button.
    event.draw.fill([x + 3.0, y + 3.0, 4.0, 4.0], 0xffe5c158);
    event.draw.fill([x + 4.0, y + 4.0, 2.0, 2.0], fill);
    if hovered {
        let label = host
            .translate("key.curios.open.desc")
            .filter(|s| s != "key.curios.open.desc")
            .unwrap_or_else(|| "Curios".into());
        let _ = event
            .draw
            .gui_tooltip(&[Text::literal(label)], event.screen.mouse);
    }
}

pub fn screen_mouse_button_pressed_pre(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    if event.button != 0 {
        return Flow::Continue;
    }
    let Some(rect) = button_rect(&event.screen) else {
        return Flow::Continue;
    };
    if !contains(rect, event.screen.mouse) {
        return Flow::Continue;
    }
    let _ = host.queue_payload_to_server(&PayloadId(OPEN_CHANNEL.into()), PayloadBytes(Vec::new()));
    Flow::Cancel
}

fn format_attribute_name(host: &dyn ClientHost, attr_id: &str) -> String {
    let path = attr_id.split(':').nth(1).unwrap_or(attr_id);
    let key = format!("attribute.name.{path}");
    if let Some(t) = host.translate(&key)
        && t != key
    {
        return t;
    }
    path.replace('.', " ")
}

fn format_modifier_line(
    host: &dyn ClientHost,
    entry: &attributes::CurioModifierEntry,
) -> (String, &'static str) {
    let positive = entry.amount >= 0.0;
    let abs = entry.amount.abs();
    let value_str = match entry.operation {
        AttributeOperation::AddValue => {
            if (abs.fract()).abs() < 1e-6 {
                format!("{}", abs.round() as i64)
            } else {
                format!("{abs:.2}")
            }
        }
        AttributeOperation::AddMultipliedBase | AttributeOperation::AddMultipliedTotal => {
            let pct = abs * 100.0;
            if (pct.fract()).abs() < 1e-6 {
                format!("{}%", pct.round() as i64)
            } else {
                format!("{pct:.1}%")
            }
        }
        _ => format!("{abs}"),
    };
    let sign = if positive { "+" } else { "-" };
    let color = if positive { "blue" } else { "red" };
    let name = format_attribute_name(host, &entry.attribute);
    (format!("{sign}{value_str} {name}"), color)
}

pub fn item_tooltip(host: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
    let wearer = host.local_player().map(|p| p.entity());
    let matching = sync::matching_player_slots(host, wearer.as_ref(), event.stack);
    if !matching.is_empty() {
        let mut names: Vec<String> = matching
            .iter()
            .map(|s| {
                let key = format!("curios.identifier.{}", s.id);
                host.translate(&key)
                    .filter(|t| t != &key)
                    .unwrap_or_else(|| format_slot_name(&s.id))
            })
            .collect();
        names.dedup();
        let prefix = host
            .translate("curios.tooltip.slot")
            .filter(|s| s != "curios.tooltip.slot")
            .unwrap_or_else(|| "Slot:".into());
        let mut line = Text::literal(format!("{prefix} {}", names.join(", ")));
        line.style.color = Some("gold".into());
        event.lines.push((line, u32::MAX));
    }

    if attributes::read_modifiers(host, event.stack).is_some_and(|a| !a.show_in_tooltip) {
        return;
    }
    for slot in &matching {
        let slot_label = slot.id.as_str();
        let ctx = crate::equipment::Context {
            id: slot_label, index: 0, visible: true, cosmetic: false, active: true,
        };
        let modifiers = attributes::resolve(crate::extensions::Side::Client, host, wearer, ctx, event.stack);
        if modifiers.is_empty() { continue; }
        let mod_key = format!("curios.modifiers.{slot_label}");
        let header_text = host
            .translate(&mod_key)
            .filter(|s| s != &mod_key)
            .unwrap_or_else(|| format!("When worn as {}:", format_slot_name(slot_label)));
        if !event
            .lines
            .iter()
            .any(|(existing, _)| matches!(&existing.content, TextContent::Literal(s) if s == &header_text))
        {
            let mut header = Text::literal(header_text);
            header.style.color = Some("gray".into());
            event.lines.push((header, u32::MAX));
            for entry in &modifiers {
                let (text, color) = format_modifier_line(host, entry);
                let mut line = Text::literal(text);
                line.style.color = Some(color.into());
                event.lines.push((line, u32::MAX));
            }
        }
    }
}
