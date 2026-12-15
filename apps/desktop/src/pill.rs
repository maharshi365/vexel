use rune::{Color, Cx, El, el, row, text, tok::type_};

pub const SIZE: (f32, f32) = (444., 56.);
pub const MINT: u32 = 0x94f6cd;

pub fn target(&(x, y): &(f64, f64), cx: &mut Cx<(f64, f64)>) -> El {
    let (w, h) = cx.window_size();
    let left = x as f32 * w - 20.;
    let top = y as f32 * h - 20.;
    el().w_full().h_full().child(
        el().size(40., 40.)
            .absolute(left, top)
            .radius(20.)
            .center()
            .border(2., Color::srgb(0x10251e))
            .child(
                el().size(36., 36.)
                    .radius(18.)
                    .border(3., Color::srgb(MINT))
                    .fill(Color::srgb(MINT).alpha(0.12)),
            ),
    )
}

pub fn wave() -> El {
    let mut r = row().gap(3.).center_y().h(28.);
    for h in [6., 14., 24., 12., 19., 9., 5.] {
        r = r.child(el().size(3., h).radius(2.).fill(Color::srgb(MINT)));
    }
    r
}

#[derive(Default)]
pub struct Pill {
    pub window: Option<rune::AppHandle<super::State>>,
    pub message: String,
    pub active: bool,
}

pub fn view(pill: &Pill, _: &mut Cx<Pill>) -> El {
    let panel = row()
        .w_full()
        .h_full()
        .center_y()
        .px(21.)
        .gap(15.)
        .radius(28.)
        .fill(Color::srgb(0x141918))
        .border(1., Color::srgb(0x374340))
        .child(wave())
        .child(
            text(&pill.message)
                .font(type_::BODY)
                .grow(1.)
                .color(Color::srgb(0xf3faf7)),
        );
    if !pill.active {
        return panel;
    }
    panel.child(
        row()
            .key("stop")
            .role("button")
            .label("Stop")
            .focusable(true)
            .center()
            .gap(7.)
            .px(11.)
            .h(30.)
            .radius(15.)
            .fill(Color::srgb(0x303937))
            .hover(Color::srgb(0x495451))
            .child(el().size(9., 9.).radius(2.).fill(Color::srgb(0xff9c91)))
            .child(text("Stop").font(type_::TITLE).color(Color::WHITE))
            .on_press(|p: &mut Pill| {
                if let Some(window) = &p.window {
                    window.update(|s, _| s.stop());
                }
            }),
    )
}
