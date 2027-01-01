use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::{glib, prelude::*};

const SMOOTH_SCROLL_DURATION_US: i64 = 240_000;
const MANUAL_SCROLL_TOLERANCE_PX: f64 = 2.5;

/// Returns `true` when the scroll viewport has moved more than one full screen height below top.
pub(crate) fn should_show_scroll_top_fab(value: f64, page_size: f64) -> bool {
    value.is_finite() && page_size.is_finite() && page_size > 0.0 && value > page_size
}

/// Cubic ease-out curve in `[0.0, 1.0]` for smooth scroll-to-top animation.
pub(crate) fn ease_out_cubic(t: f64) -> f64 {
    let clamped = t.clamp(0.0, 1.0);
    1.0 - (1.0 - clamped).powi(3)
}

fn ensure_fab_css() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let Some(display) = gtk4::gdk::Display::default() else {
            return;
        };
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(
            ".koe-scroll-top-fab { \
                box-shadow: 0 3px 10px rgba(0, 0, 0, 0.24); \
            }",
        );
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

/// Wraps a `gtk4::ScrolledWindow` in a `gtk4::Overlay` with a bottom-right circular
/// scroll-to-top button that fades in once scrolled past one viewport height.
pub(crate) fn wrap_with_scroll_top_fab(scrolled: &gtk4::ScrolledWindow) -> gtk4::Overlay {
    ensure_fab_css();

    let overlay = gtk4::Overlay::builder()
        .vexpand(true)
        .hexpand(true)
        .child(scrolled)
        .build();

    let fab_btn = gtk4::Button::builder()
        .icon_name("go-up-symbolic")
        .tooltip_text("回到顶部")
        .width_request(42)
        .height_request(42)
        .css_classes(["circular", "osd", "koe-scroll-top-fab"])
        .build();

    let revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::Crossfade)
        .transition_duration(200)
        .reveal_child(false)
        .halign(gtk4::Align::End)
        .valign(gtk4::Align::End)
        .margin_end(20)
        .margin_bottom(20)
        .child(&fab_btn)
        .build();
    // Prevent hidden revealer from intercepting clicks on items underneath.
    revealer.set_can_target(false);

    overlay.add_overlay(&revealer);

    let vadj = scrolled.vadjustment();
    let sync_visibility: Rc<dyn Fn()> = {
        let adj = vadj.clone();
        let rev = revealer.clone();
        Rc::new(move || {
            let show = should_show_scroll_top_fab(adj.value(), adj.page_size());
            rev.set_reveal_child(show);
            rev.set_can_target(show);
        })
    };

    {
        let sync = Rc::clone(&sync_visibility);
        vadj.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_visibility);
        vadj.connect_page_size_notify(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_visibility);
        vadj.connect_upper_notify(move |_| sync());
    }
    sync_visibility();

    let anim_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let active_tick: Rc<RefCell<Option<gtk4::TickCallbackId>>> = Rc::new(RefCell::new(None));

    {
        let scroller_ref = scrolled.clone();
        let adj = vadj.clone();
        let gen_ref = Rc::clone(&anim_gen);
        let tick_slot = Rc::clone(&active_tick);

        fab_btn.connect_clicked(move |_| {
            if let Some(prev) = tick_slot.borrow_mut().take() {
                prev.remove();
            }
            let my_gen = gen_ref.get().wrapping_add(1);
            gen_ref.set(my_gen);

            let start_val = adj.value();
            if start_val <= 1.0 {
                adj.set_value(0.0);
                return;
            }

            let animations_enabled = gtk4::Settings::default()
                .map(|s| s.is_gtk_enable_animations())
                .unwrap_or(true);
            if !animations_enabled {
                adj.set_value(0.0);
                return;
            }

            let start_time: Cell<Option<i64>> = Cell::new(None);
            let last_written: Cell<f64> = Cell::new(start_val);
            let adj_tick = adj.clone();
            let gen_tick = Rc::clone(&gen_ref);
            let tick_slot_inner = Rc::clone(&tick_slot);

            let tick_id = scroller_ref.add_tick_callback(move |_, clock| {
                if gen_tick.get() != my_gen {
                    return glib::ControlFlow::Break;
                }
                // Cancel immediately if user manually scrolled during animation.
                if (adj_tick.value() - last_written.get()).abs() > MANUAL_SCROLL_TOLERANCE_PX {
                    let _ = tick_slot_inner.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                let now = clock.frame_time();
                let t0 = match start_time.get() {
                    Some(t) => t,
                    None => {
                        start_time.set(Some(now));
                        now
                    }
                };
                let elapsed = (now - t0).max(0);
                let progress = (elapsed as f64) / (SMOOTH_SCROLL_DURATION_US as f64);
                if progress >= 1.0 {
                    adj_tick.set_value(0.0);
                    last_written.set(0.0);
                    let _ = tick_slot_inner.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                let next_val = start_val * (1.0 - ease_out_cubic(progress));
                adj_tick.set_value(next_val);
                last_written.set(next_val);
                glib::ControlFlow::Continue
            });
            *tick_slot.borrow_mut() = Some(tick_id);
        });
    }

    overlay
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fab_visibility_triggers_only_past_one_full_viewport_height() {
        assert!(!should_show_scroll_top_fab(0.0, 600.0));
        assert!(!should_show_scroll_top_fab(599.9, 600.0));
        assert!(!should_show_scroll_top_fab(600.0, 600.0));
        assert!(should_show_scroll_top_fab(600.1, 600.0));
        assert!(should_show_scroll_top_fab(1800.0, 600.0));
        assert!(!should_show_scroll_top_fab(500.0, 0.0));
        assert!(!should_show_scroll_top_fab(f64::NAN, 600.0));
        assert!(!should_show_scroll_top_fab(800.0, f64::INFINITY));
    }

    #[test]
    fn ease_out_cubic_is_bounded_and_monotonic() {
        assert_eq!(ease_out_cubic(-0.5), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(1.5), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5);
        assert!(ease_out_cubic(0.25) < ease_out_cubic(0.5));
        assert!(ease_out_cubic(0.5) < ease_out_cubic(0.75));
    }
}
