use rune::{Color, Cx, El, el, row, text, tok::type_};

pub const SIZE: (f32, f32) = (444., 56.);
pub const MINT: u32 = 0x94f6cd;

pub fn wave() -> El {
    let mut r = row().gap(3.).center_y().h(28.);
    for h in [6., 14., 24., 12., 19., 9., 5.] {
        r = r.child(el().size(3., h).radius(2.).fill(Color::srgb(MINT)));
    }
    r
}

pub fn view(message: &String, _: &mut Cx<String>) -> El {
    row()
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
            text(message)
                .font(type_::BODY)
                .grow(1.)
                .color(Color::srgb(0xf3faf7)),
        )
}
