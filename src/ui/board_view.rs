use super::{board3d::Camera, image_handle::ImageHandle, messages::Message};
use crate::repr::board::Board;
use iced::{mouse, Color, Event, Fill, Length, Point, Rectangle, Renderer, Size, Theme};
use iced_wgpu::core::{
    image::{Image, Renderer as _},
    layout,
    renderer::{Quad, Style},
    widget::tree,
    Clipboard, Layout, Renderer as _, Shell, Widget,
};

pub(super) struct BoardView<'a> {
    pub board: &'a Board,
    pub camera: Camera,
    pub selected: Option<u32>,
    pub targets: &'a [u32],
    pub last: Option<u32>,
    pub flat: Option<&'a ImageHandle>,
    pub playable: bool,
}

#[derive(Default, Clone, Copy)]
enum Gesture {
    #[default]
    Idle,
    Pressed {
        from: u32,
        start: Point,
        was_selected: bool,
    },
    Dragging(u32),
    Orbit(Point, Camera),
}

impl BoardView<'_> {
    fn hit(&self, point: Point, size: Size, dropping: bool) -> Option<u32> {
        if self.flat.is_some() {
            let file = (point.x * 8. / size.width) as u32;
            let row = (point.y * 8. / size.height) as u32;
            return (file < 8 && row < 8).then(|| (7 - row) * 8 + file);
        }
        self.pick(point, size, dropping)
    }

    fn draw_flat(
        &self,
        renderer: &mut Renderer,
        images: &ImageHandle,
        bounds: Rectangle,
        drag: Option<Point>,
    ) {
        let cell = bounds.width / 8.;
        let hover = drag.and_then(|point| self.hit(point, bounds.size(), true));
        let piece = |square| {
            let side = self.board.is_black_occupied(square) as u32;
            self.board
                .lift_piece_type_at(square, side)
                .map(|p| Image::new(&images.img_handles[p as usize]))
        };
        for square in 0..64 {
            let file = square % 8;
            let rank = square / 8;
            let tile = Rectangle {
                x: bounds.x + file as f32 * cell,
                y: bounds.y + (7 - rank) as f32 * cell,
                width: cell,
                height: cell,
            };
            let selected = self.selected == Some(square);
            let target = self.selected.is_some() && self.targets.contains(&square);
            let color = if target && hover == Some(square) {
                Color::from_rgb(0.55, 0.78, 0.54)
            } else if selected {
                Color::from_rgb(1., 1., 0.)
            } else if (file + rank) % 2 == 0 {
                Color::from_rgb(0.47, 0.40, 0.30)
            } else {
                Color::from_rgb(0.94, 0.90, 0.86)
            };
            renderer.fill_quad(
                Quad {
                    bounds: tile,
                    ..Default::default()
                },
                color,
            );
            if !selected || drag.is_none() {
                if let Some(image) = piece(square) {
                    renderer.draw_image(image, tile.zoom(0.75), bounds);
                }
            }
            if target {
                let handle = if self.board.is_occupied(square) {
                    &images.target_circle_handle
                } else {
                    &images.target_ball_handle
                };
                renderer.draw_image(Image::new(handle), tile, bounds);
            }
        }
        if let Some((point, image)) = drag.zip(self.selected.and_then(piece)) {
            let tile = Rectangle {
                x: bounds.x + point.x - cell / 2.,
                y: bounds.y + point.y - cell / 2.,
                width: cell,
                height: cell,
            };
            renderer.draw_image(image, tile.zoom(0.75), bounds);
        }
    }
}

impl Widget<Message, Theme, Renderer> for BoardView<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Gesture>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Gesture::Idle)
    }

    fn diff(&self, tree: &mut tree::Tree) {
        let gesture = tree.state.downcast_mut::<Gesture>();
        if let Gesture::Pressed { from, .. } | Gesture::Dragging(from) = *gesture {
            if !self.playable || self.selected != Some(from) {
                *gesture = Gesture::Idle;
            }
        }
    }

    fn size(&self) -> Size<Length> {
        if self.flat.is_some() {
            Size::new(640.into(), 640.into())
        } else {
            Size::new(Fill, Fill)
        }
    }

    fn layout(
        &mut self,
        _: &mut tree::Tree,
        _: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = self.size();
        layout::atomic(limits, size.width, size.height)
    }

    fn draw(
        &self,
        tree: &tree::Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let drag = match tree.state.downcast_ref::<Gesture>() {
            Gesture::Dragging(_) => cursor.position_in(bounds),
            _ => None,
        };
        if let Some(images) = self.flat {
            self.draw_flat(renderer, images, bounds, drag);
        } else if let Renderer::Primary(gpu) = renderer {
            self.draw_3d(gpu, bounds, drag);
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
        if self.flat.is_none() && matches!(renderer, Renderer::Secondary(_)) {
            shell.publish(Message::SoftwareRenderer);
            return;
        }
        let bounds = layout.bounds();
        let hit = |dropping| {
            cursor
                .position_in(bounds)
                .and_then(|p| self.hit(p, bounds.size(), dropping))
        };
        let gesture = tree.state.downcast_mut::<Gesture>();
        match (event, *gesture) {
            (Event::Mouse(ButtonPressed(Button::Left)), Gesture::Idle) if self.playable => {
                let Some(from) = hit(false) else { return };
                let was_selected = self.selected == Some(from);
                if self.board.is_occupied_by(from, self.board.turn) {
                    *gesture = Gesture::Pressed {
                        from,
                        start: cursor.position().unwrap(),
                        was_selected,
                    };
                }
                if !was_selected {
                    shell.publish(Message::SquareClicked(from));
                }
            }
            (Event::Mouse(ButtonPressed(Button::Right)), Gesture::Idle)
                if self.flat.is_none() && cursor.is_over(bounds) =>
            {
                *gesture = Gesture::Orbit(cursor.position().unwrap(), self.camera);
            }
            (Event::Mouse(CursorMoved { position }), Gesture::Orbit(start, camera)) => {
                let delta = *position - start;
                shell.publish(Message::CameraChanged(Camera {
                    yaw: (camera.yaw - delta.x * 0.24).clamp(-45., 45.),
                    tilt: (camera.tilt + delta.y * 0.18).clamp(36., 85.),
                    ..camera
                }));
            }
            (Event::Mouse(CursorMoved { position }), Gesture::Pressed { from, start, .. }) => {
                if start.distance(*position) >= 4. {
                    *gesture = Gesture::Dragging(from);
                    shell.request_redraw();
                }
            }
            (Event::Mouse(CursorMoved { .. }), Gesture::Dragging(_)) => shell.request_redraw(),
            (Event::Mouse(ButtonReleased(Button::Left)), Gesture::Dragging(from)) => {
                shell.publish(Message::PieceDropped(from, hit(true)));
                *gesture = Gesture::Idle;
            }
            (
                Event::Mouse(ButtonReleased(Button::Left)),
                Gesture::Pressed {
                    from, was_selected, ..
                },
            ) => {
                if was_selected {
                    shell.publish(Message::SquareClicked(from));
                }
                *gesture = Gesture::Idle;
            }
            (Event::Mouse(ButtonReleased(Button::Right)), Gesture::Orbit(..)) => {
                *gesture = Gesture::Idle
            }
            (Event::Mouse(CursorLeft) | Event::Window(iced::window::Event::Unfocused), _) => {
                if let Gesture::Dragging(from) = *gesture {
                    shell.publish(Message::PieceDropped(from, None));
                }
                *gesture = Gesture::Idle;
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
        if matches!(
            tree.state.downcast_ref::<Gesture>(),
            Gesture::Dragging(_) | Gesture::Orbit(..)
        ) {
            mouse::Interaction::Grabbing
        } else if self.playable
            && cursor
                .position_in(bounds)
                .and_then(|p| self.hit(p, bounds.size(), false))
                .is_some()
        {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}
