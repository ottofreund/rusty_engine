mod mesh;
mod renderer;

use super::board_view::BoardView;
use crate::repr::_move;
use glam::{vec2, vec3, Mat4, Vec2, Vec3};
use iced::{Point, Rectangle, Size};
use iced_wgpu::primitive::Renderer as _;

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
            tilt: 60.,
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
        ) * 30.5;
        let view = Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
        let vp = Mat4::perspective_rh(0.3, size.width / size.height, 15., 100.) * view;

        // Fit both the woodwork and the back rank's crowns without changing the lens.
        let mut min = Vec2::splat(f32::MAX);
        let mut max = -min;
        for x in [-1., 1.] {
            for z in [-1., 1.] {
                for (r, h) in [(4.49, -0.55), (4.55, 0.), (3.83, 1.65)] {
                    let p = vp.project_point3(vec3(x * r, h, z * r)).truncate();
                    min = min.min(p);
                    max = max.max(p);
                }
            }
        }
        let scale = 1.68 / (max - min).max_element();
        let fit = Mat4::from_translation(vec3(0., -0.028, 0.))
            * Mat4::from_scale(vec3(scale, scale, 1.))
            * Mat4::from_translation((-(max + min) * 0.5).extend(0.));
        (fit * vp, eye)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Scene {
    projection: [[f32; 4]; 4],
    eye: [f32; 4],
    // Lifted piece position and source square + 1 (zero when idle).
    drag: [f32; 4],
    // Piece id + 1, selection, legal destination, previous engine move.
    squares: [[u32; 4]; 64],
}

fn square_at(p: Vec3) -> Option<usize> {
    let file = (p.x + 4.).floor() as i32;
    let rank = (4. - p.z).floor() as i32;
    ((0..8).contains(&file) && (0..8).contains(&rank)).then_some((file + rank * 8) as usize)
}

fn cursor_ray(projection: Mat4, eye: Vec3, point: Point, size: Size) -> Vec3 {
    projection.inverse().project_point3(vec3(
        2. * point.x / size.width - 1.,
        1. - 2. * point.y / size.height,
        0.,
    )) - eye
}

impl BoardView<'_> {
    fn square(&self, index: usize) -> u32 {
        if self.camera.flipped {
            63 - index as u32
        } else {
            index as u32
        }
    }

    pub(super) fn draw_3d(
        &self,
        gpu: &mut iced_wgpu::Renderer,
        bounds: Rectangle,
        drag: Option<Point>,
    ) {
        gpu.draw_primitive(bounds, self.scene(bounds.size(), drag));
    }

    fn scene(&self, size: Size, drag: Option<Point>) -> Scene {
        let (projection, eye) = self.camera.projection(size);
        let mut squares = std::array::from_fn(|index| {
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
        let drag = drag.zip(self.selected).map_or([0.; 4], |(point, square)| {
            let ray = cursor_ray(projection, eye, point, size);
            if let Some(i) = square_at(eye - ray * (eye.y / ray.y)) {
                if squares[i][2] != 0 {
                    squares[i][2] = 2;
                }
            }
            let center = eye + ray * ((0.8 - eye.y) / ray.y);
            let index = self.square(square as usize);
            [center.x, 0.18, center.z, (index + 1) as f32]
        });
        Scene {
            drag,
            projection: projection.to_cols_array_2d(),
            eye: eye.extend(self.camera.flipped as u32 as f32).into(),
            squares,
        }
    }

    pub(super) fn pick(&self, point: Point, size: Size, dropping: bool) -> Option<u32> {
        let (projection, eye) = self.camera.projection(size);
        let ray = cursor_ray(projection, eye, point, size);
        let at = |height| eye + ray * ((height - eye.y) / ray.y);
        let base = at(0.);
        let ground = square_at(base).map(|i| self.square(i));
        let offset = |p: Vec3| vec2(p.x.fract().abs() - 0.5, p.z.fract().abs() - 0.5).length();
        // Drops track the board plane. Reserve square centers for clicks even at low tilt.
        if dropping || (ground.is_some() && offset(base) < 0.2) {
            return ground;
        }
        // Tall pieces extend over the square behind them.
        for h in [1.75, 1.54, 1.3, 1.1, 0.95, 0.75, 0.54, 0.3, 0.15] {
            let p = at(h);
            let Some(i) = square_at(p) else { continue };
            let square = self.square(i);
            let Some(piece) = self
                .board
                .lift_piece_type_at(square, self.board.is_black_occupied(square) as u32)
            else {
                continue;
            };
            let height = mesh::HEIGHTS[piece as usize % 6];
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repr::{
        board::Board,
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
                flat: None,
                playable: true,
            };
            for i in 0..64 {
                let p = vec3((i % 8) as f32 - 3.5, 0., 3.5 - (i / 8) as f32);
                assert_eq!(
                    view.pick(screen(camera, size, p), size, false),
                    Some(if camera.flipped { 63 - i } else { i })
                );
            }
            assert_eq!(
                view.pick(screen(camera, size, vec3(-4.2, 0., 0.)), size, false),
                None
            );
            let scene = view.scene(size, None);
            assert_eq!(scene.drag, [0.; 4]);
            let index = |i: usize| if camera.flipped { 63 - i } else { i };
            let direction = if camera.flipped { -1. } else { 1. };
            let point = screen(camera, size, vec3(0.5, 0., 0.5) * direction);
            let dragging = view.scene(size, Some(point));
            let [x, _, z, instance] = dragging.drag;
            assert_eq!(dragging.squares[index(28)][2], 2);
            assert_eq!(view.pick(point, size, true), Some(28));
            assert_eq!(instance, (index(12) + 1) as f32);
            assert!(screen(camera, size, vec3(x, 0.8, z)).distance(point) < 0.01);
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
            flat: None,
            playable: true,
        };
        let pawn = screen(camera, size, vec3(0.5, 1.07, 2.5));
        assert_eq!(view.pick(pawn, size, false), Some(12));
        view.selected = Some(12);
        view.targets = &[20, 28];
        assert_eq!(view.pick(pawn, size, false), Some(12));
        assert_eq!(view.pick(pawn, size, true), Some(20));
        assert_eq!(
            view.pick(screen(camera, size, vec3(0.5, 0., 1.5)), size, false),
            Some(20)
        );
    }
}
