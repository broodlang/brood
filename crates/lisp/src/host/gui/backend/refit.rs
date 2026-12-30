//! The last frame, painted while a resized window waits for its app's next (ADR-1035).
//!
//! A frame laid out in pixels is right for one window size. A window repaints on every resize,
//! before its app has drawn for the new size, and an app that is busy (a game loading) may not for
//! a while: painted as it was, the old picture sat in a corner of a grown window, or was cut off
//! by a shrunk one. It is stretched over the new size instead, as a compositor does.

use crate::host::gui::Op;

/// `frame`, laid out for a window of `from` pixels, stretched over one of `to`. `None` when it
/// paints as it is: the size is the same, or an op is not placed in window pixels (the cell grid
/// reflows by itself) or is not to be drawn at a size its app did not ask for (a kernel's 3D
/// scene, whose targets and history are kept by size).
pub(super) fn refit(frame: &[Op], from: (u32, u32), to: (u32, u32)) -> Option<Vec<Op>> {
    if from == to || from.0 == 0 || from.1 == 0 || to.0 == 0 || to.1 == 0 {
        return None;
    }
    let across = to.0 as f32 / from.0 as f32;
    let down = to.1 as f32 / from.1 as f32;
    // What has one size and not two (a letter, a corner, a light) keeps its shape.
    let even = across.min(down);
    frame
        .iter()
        .map(|op| {
            let mut op = op.clone();
            match &mut op {
                Op::Quad {
                    x,
                    y,
                    w,
                    h,
                    radius,
                    outline,
                    ..
                } => {
                    *x *= across;
                    *y *= down;
                    *w *= across;
                    *h *= down;
                    // (a negative radius says square, whatever its size)
                    if *radius > 0.0 {
                        *radius *= even;
                    }
                    *outline *= even;
                }
                Op::Sprite { x, y, w, h, .. } => {
                    *x *= across;
                    *y *= down;
                    *w *= across;
                    *h *= down;
                }
                Op::TextPx { x, y, px, .. } => {
                    *x *= across;
                    *y *= down;
                    *px *= even;
                }
                Op::Light { x, y, radius, .. } => {
                    *x *= across;
                    *y *= down;
                    *radius *= even;
                }
                Op::Clear
                | Op::Ambient { .. }
                | Op::Overlay
                | Op::Bloom { .. }
                | Op::Crt { .. }
                | Op::Sound { .. }
                | Op::Music { .. }
                | Op::Ambience { .. }
                | Op::Tag(_) => {}
                _ => return None,
            }
            Some(op)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Op {
        Op::Quad {
            x,
            y,
            w,
            h,
            color: [1, 2, 3, 255],
            rot: 0.0,
            radius,
            outline: 0.0,
        }
    }

    #[test]
    fn a_picture_that_filled_the_window_fills_the_resized_one() {
        let frame = [
            quad(0.0, 0.0, 640.0, 360.0, -1.0),
            quad(320.0, 180.0, 64.0, 36.0, 4.0),
        ];
        let grown = refit(&frame, (640, 360), (1920, 1440)).expect("refitted");
        assert!(grown[0] == quad(0.0, 0.0, 1920.0, 1440.0, -1.0));
        assert!(grown[1] == quad(960.0, 720.0, 192.0, 144.0, 12.0));
        let shrunk = refit(&frame, (640, 360), (320, 180)).expect("refitted");
        assert!(shrunk[0] == quad(0.0, 0.0, 320.0, 180.0, -1.0));
    }

    #[test]
    fn a_frame_of_the_window_s_own_size_or_of_cells_paints_as_it_is() {
        let frame = [quad(0.0, 0.0, 640.0, 360.0, -1.0)];
        assert!(refit(&frame, (640, 360), (640, 360)).is_none());
        assert!(refit(&frame, (0, 0), (640, 360)).is_none());
        let cells = [
            quad(0.0, 0.0, 640.0, 360.0, -1.0),
            Op::Text {
                row: 0,
                col: 0,
                s: "words".into(),
                face: crate::host::gui::Face::default(),
            },
        ];
        assert!(refit(&cells, (640, 360), (1280, 720)).is_none());
    }
}
