mod mesh;
mod renderer;

use super::messages::Message;
use crate::repr::{_move, board::Board};
use glam::{vec2, vec3, Mat4, Vec2, Vec3};
use iced::{mouse, Element, Event, Fill, Length, Point, Rectangle, Renderer, Size, Theme};
use iced_wgpu::{
    core::{layout, renderer::Style, widget::tree, Clipboard, Layout, Shell, Widget},
    primitive::Renderer as _,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub(super) yaw: f32,
    pub(super) tilt: f32,
    pub flipped: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.,
            tilt: 53.,
            flipped: false,
        }
    }
}

impl Camera {
    fn projection(self, size: Size) -> (Mat4, Vec3) {
        let angle = self.tilt.to_radians();
        let yaw = self.yaw.to_radians();
        let eye = vec3(
            angle.cos() * yaw.sin(),
            angle.sin(),
            angle.cos() * yaw.cos(),
        ) * 35.;
        let view = Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
        let vp = Mat4::perspective_rh(0.3, size.width / size.height, 15., 100.) * view;

        // Fit both the woodwork and the back rank's crowns without changing the lens.
        let mut min = Vec2::splat(f32::MAX);
        let mut max = -min;
        for x in [-1., 1.] {
            for z in [-1., 1.] {
                for (r, h) in [(4.55, -0.31), (4.55, 0.), (3.83, 1.52)] {
                    let p = vp.project_point3(vec3(x * r, h, z * r)).truncate();
                    min = min.min(p);
                    max = max.max(p);
                }
            }
        }
        let scale = 1.88 / (max - min).max_element();
        let fit = Mat4::from_scale(vec3(scale, scale, 1.))
            * Mat4::from_translation((-(max + min) * 0.5).extend(0.));
        (fit * vp, eye)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Scene {
    projection: [[f32; 4]; 4],
    eye: [f32; 4],
    // Piece id + 1, selection, legal destination, previous engine move.
    squares: [[u32; 4]; 64],
}

fn square_at(p: Vec3) -> Option<usize> {
    let file = (p.x + 4.).floor() as i32;
    let rank = (4. - p.z).floor() as i32;
    ((0..8).contains(&file) && (0..8).contains(&rank)).then_some((file + rank * 8) as usize)
}

struct BoardView<'a> {
    board: &'a Board,
    camera: Camera,
    selected: Option<u32>,
    targets: &'a [u32],
    last: Option<u32>,
}

impl BoardView<'_> {
    fn square(&self, index: usize) -> u32 {
        if self.camera.flipped {
            63 - index as u32
        } else {
            index as u32
        }
    }

    fn scene(&self, size: Size) -> Scene {
        let (projection, eye) = self.camera.projection(size);
        let squares = std::array::from_fn(|index| {
            let square = self.square(index);
            let owner = self.board.is_black_occupied(square) as u32;
            let piece = self.board.lift_piece_type_at(square, owner);
            let last = self
                .last
                .is_some_and(|m| [_move::get_init(m), _move::get_target(m)].contains(&square));
            [
                piece.map_or(0, |p| p + 1),
                (self.selected == Some(square)) as u32,
                (self.selected.is_some() && self.targets.contains(&square)) as u32,
                last as u32,
            ]
        });
        Scene {
            projection: projection.to_cols_array_2d(),
            eye: eye.extend(self.camera.flipped as u32 as f32).into(),
            squares,
        }
    }

    fn pick(&self, point: Point, size: Size) -> Option<u32> {
        let (projection, eye) = self.camera.projection(size);
        let ray = projection.inverse().project_point3(vec3(
            2. * point.x / size.width - 1.,
            1. - 2. * point.y / size.height,
            0.,
        )) - eye;
        let at = |height| eye + ray * ((height - eye.y) / ray.y);
        let base = at(0.);
        let ground = square_at(base).map(|i| self.square(i));
        let offset = |p: Vec3| vec2(p.x.fract().abs() - 0.5, p.z.fract().abs() - 0.5).length();
        if offset(base) < 0.2 && ground.is_some_and(|s| self.board.is_occupied(s)) {
            return ground;
        }
        if self.selected.is_some() && ground.is_some_and(|s| self.targets.contains(&s)) {
            return ground;
        }
        // Tall pieces extend over the square behind them.
        for h in [1.56, 1.32, 1.1, 0.95, 0.75, 0.54, 0.3, 0.15] {
            let p = at(h);
            let Some(i) = square_at(p) else { continue };
            let square = self.square(i);
            let Some(piece) = self
                .board
                .lift_piece_type_at(square, self.board.is_black_occupied(square) as u32)
            else {
                continue;
            };
            let height = [0.93, 1.3, 1.325, 1.105, 1.49, 1.59][piece as usize % 6];
            let radius = if h > 1.5 {
                0.11
            } else if h <= 0.3 {
                0.32
            } else if h < height * 0.68 {
                0.15
            } else {
                0.21
            };
            if h <= height && offset(p) < radius {
                return Some(square);
            }
        }
        ground
    }
}

#[derive(Default)]
struct Orbit {
    start: Option<(Point, Camera)>,
}

impl Widget<Message, Theme, Renderer> for BoardView<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Orbit>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Orbit::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Fill, Fill)
    }
    fn layout(
        &mut self,
        _: &mut tree::Tree,
        _: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Fill, Fill)
    }

    fn draw(
        &self,
        _: &tree::Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        if let Renderer::Primary(gpu) = renderer {
            gpu.draw_primitive(layout.bounds(), self.scene(layout.bounds().size()));
        }
    }

    fn update(
        &mut self,
        tree: &mut tree::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        use mouse::{Button, Event::*};
        if matches!(renderer, Renderer::Secondary(_)) {
            shell.publish(Message::SoftwareRenderer);
            return;
        }
        let bounds = layout.bounds();
        let orbit = tree.state.downcast_mut::<Orbit>();
        match event {
            Event::Mouse(ButtonPressed(Button::Left)) => {
                let Some(square) = cursor
                    .position_in(bounds)
                    .and_then(|p| self.pick(p, bounds.size()))
                else {
                    return;
                };
                shell.publish(Message::SquareClicked(square));
            }
            Event::Mouse(ButtonPressed(Button::Right)) if cursor.is_over(bounds) => {
                orbit.start = cursor.position().map(|p| (p, self.camera));
            }
            Event::Mouse(CursorMoved { position }) => {
                let Some((start, camera)) = orbit.start else {
                    return;
                };
                let delta = *position - start;
                shell.publish(Message::CameraChanged(Camera {
                    yaw: (camera.yaw - delta.x * 0.24).clamp(-45., 45.),
                    tilt: (camera.tilt + delta.y * 0.18).clamp(36., 85.),
                    ..camera
                }));
            }
            Event::Mouse(ButtonReleased(Button::Right) | CursorLeft)
            | Event::Window(iced::window::Event::Unfocused) => {
                orbit.start = None;
                return;
            }
            _ => return,
        }
        shell.capture_event();
    }

    fn mouse_interaction(
        &self,
        tree: &tree::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        if tree.state.downcast_ref::<Orbit>().start.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor
            .position_in(bounds)
            .and_then(|p| self.pick(p, bounds.size()))
            .is_some()
        {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

pub(super) fn view<'a>(
    board: &'a Board,
    camera: Camera,
    selected: Option<u32>,
    targets: &'a [u32],
    last: Option<u32>,
) -> Element<'a, Message> {
    Element::new(BoardView {
        board,
        camera,
        selected,
        targets,
        last,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repr::{
        move_gen::MoveGen,
        types::{B_ROOK, W_KING, W_PAWN},
    };

    fn screen(camera: Camera, size: Size, world: Vec3) -> Point {
        let p = camera.projection(size).0.project_point3(world);
        Point::new((1. + p.x) * size.width / 2., (1. - p.y) * size.height / 2.)
    }

    #[test]
    fn projection_picks_every_square_from_either_side() {
        let board = Board::default_board(&MoveGen::init());
        for (size, camera) in [
            (Size::new(1024., 776.), Camera::default()),
            (
                Size::new(658., 745.),
                Camera {
                    yaw: -45.,
                    tilt: 36.,
                    flipped: true,
                },
            ),
            (
                Size::new(1600., 780.),
                Camera {
                    yaw: 32.,
                    tilt: 85.,
                    flipped: false,
                },
            ),
        ] {
            let view = BoardView {
                board: &board,
                camera,
                selected: Some(12),
                targets: &[20, 28],
                last: None,
            };
            for i in 0..64 {
                let p = vec3((i % 8) as f32 - 3.5, 0., 3.5 - (i / 8) as f32);
                assert_eq!(
                    view.pick(screen(camera, size, p), size),
                    Some(if camera.flipped { 63 - i } else { i })
                );
            }
            assert_eq!(
                view.pick(screen(camera, size, vec3(-4.2, 0., 0.)), size),
                None
            );
            let scene = view.scene(size);
            let index = |i: usize| if camera.flipped { 63 - i } else { i };
            assert_eq!(scene.squares[index(12)], [W_PAWN + 1, 1, 0, 0]);
            assert_eq!(scene.squares[index(20)], [0, 0, 1, 0]);
            assert_eq!(scene.squares[index(4)][0], W_KING + 1);
            assert_eq!(scene.squares[index(56)][0], B_ROOK + 1);
        }
    }

    #[test]
    fn pawn_head_and_legal_destination_are_both_clickable() {
        let board = Board::default_board(&MoveGen::init());
        let camera = Camera::default();
        let size = Size::new(1024., 776.);
        let mut view = BoardView {
            board: &board,
            camera,
            selected: None,
            targets: &[],
            last: None,
        };
        let pawn = screen(camera, size, vec3(0.5, 0.75, 2.5));
        assert_eq!(view.pick(pawn, size), Some(12));
        view.selected = Some(12);
        view.targets = &[20, 28];
        assert_eq!(
            view.pick(screen(camera, size, vec3(0.5, 0., 1.5)), size),
            Some(20)
        );
    }
}
