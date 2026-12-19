use super::*;

use iced::mouse::{
    Button::Left,
    Event::{ButtonPressed, ButtonReleased, CursorMoved},
};
use iced::{mouse, Event, Point, Renderer};
use iced_wgpu::core::{
    clipboard, layout, renderer::Headless, widget::Tree, Layout, Rectangle, Shell,
};

fn renderer(backend: &str) -> Renderer {
    iced::futures::executor::block_on(Renderer::new(
        iced::Font::default(),
        16.into(),
        Some(backend),
    ))
    .unwrap()
}

fn event(
    state: &AppState,
    tree: &mut Tree,
    renderer: &Renderer,
    event: Event,
    cursor: mouse::Cursor,
) -> Vec<Message> {
    let mut element = view(state);
    tree.diff(element.as_widget());
    let size = Size::new(1024., 820.);
    let node =
        element
            .as_widget_mut()
            .layout(tree, renderer, &layout::Limits::new(Size::ZERO, size));
    let mut messages = vec![];
    element.as_widget_mut().update(
        tree,
        &event,
        Layout::new(&node),
        cursor,
        renderer,
        &mut clipboard::Null,
        &mut Shell::new(&mut messages),
        &Rectangle::with_size(size),
    );
    messages
}

#[test]
fn software_renderer_switches_to_flat_board() {
    let mut state = AppState::default();
    let messages = event(
        &state,
        &mut Tree::empty(),
        &renderer("tiny-skia"),
        Event::Window(iced::window::Event::RedrawRequested(Instant::now())),
        mouse::Cursor::Unavailable,
    );
    assert_eq!(messages, [Message::SoftwareRenderer]);
    let _ = update(&mut state, messages[0].clone());
    assert!(!state.board_3d);
    assert!(!state.supports_3d);
}

fn pointer(
    state: &mut AppState,
    tree: &mut Tree,
    renderer: &Renderer,
    event_type: mouse::Event,
    point: Point,
) {
    for msg in event(
        state,
        tree,
        renderer,
        Event::Mouse(event_type),
        mouse::Cursor::Available(point),
    ) {
        let _ = update(state, msg);
    }
}

#[test]
fn flat_board_click_drag_and_cancel() {
    let mut state = AppState::default();
    state.board_3d = false;
    let renderer = renderer("tiny-skia");
    let mut tree = Tree::empty();
    let mut send =
        |state: &mut AppState, event, point| pointer(state, &mut tree, &renderer, event, point);
    let e2 = Point::new(552., 632.);
    let e4 = Point::new(552., 472.);
    let illegal = Point::new(472., 472.);
    let outside = Point::new(90., 472.);
    send(&mut state, ButtonPressed(Left), e2);
    send(&mut state, CursorMoved { position: e4 }, e4);
    send(&mut state, mouse::Event::CursorLeft, outside);
    assert!(state.selected_square.is_none());
    send(&mut state, ButtonReleased(Left), e4);
    assert!(state.game.position.played_moves_stack.is_empty());

    for position in [illegal, outside, e2] {
        send(&mut state, ButtonPressed(Left), e2);
        send(&mut state, CursorMoved { position: e4 }, e4);
        send(&mut state, ButtonReleased(Left), position);
        assert!(state.selected_square.is_none());
        assert!(state.game.position.played_moves_stack.is_empty());
    }
    send(&mut state, ButtonPressed(Left), e2);
    send(&mut state, ButtonReleased(Left), e2);
    assert_eq!(state.selected_square, Some(12));
    send(&mut state, ButtonPressed(Left), e2);
    send(&mut state, CursorMoved { position: e4 }, e4);
    send(&mut state, ButtonReleased(Left), e4);
    assert!(state.game.position.board.is_white_occupied(28));
    assert_eq!(state.game.position.played_moves_stack.len(), 1);
    assert!(state.active_search.is_some());
}

#[test]
#[ignore = "Requires a wgpu adapter"]
fn render_preview() {
    let mut state = AppState::default();
    let mut renderer = renderer("wgpu");
    let click = |state: &AppState, x, y| {
        event(
            state,
            &mut Tree::empty(),
            &renderer,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            mouse::Cursor::Available(iced::Point::new(x, y)),
        )
    };
    assert_eq!(click(&state, 562., 570.), [Message::SquareClicked(12)]);
    let _ = update(&mut state, Message::SquareClicked(12));
    assert_eq!(click(&state, 562., 459.), [Message::SquareClicked(28)]);
    let _ = update(&mut state, Message::SquareClicked(12));
    let theme = theme();
    let e4 = Point::new(555., 470.);
    let mut tree = Tree::empty();
    let right = mouse::Button::Right;
    pointer(
        &mut state,
        &mut tree,
        &renderer,
        ButtonPressed(right),
        Point::new(556., 580.),
    );
    pointer(
        &mut state,
        &mut tree,
        &renderer,
        CursorMoved { position: e4 },
        e4,
    );
    pointer(&mut state, &mut tree, &renderer, ButtonReleased(right), e4);
    assert!(state.selected_square.is_none());
    assert!(state.camera.tilt < Camera::default().tilt);
    state.camera = Camera::default();

    for i in 0..4 {
        let mut cursor = mouse::Cursor::Unavailable;
        if i == 1 {
            state.camera = Camera {
                yaw: -25.,
                tilt: 36.,
                flipped: true,
            };
            state.show_history = true;
            let _ = update(&mut state, Message::SquareClicked(12));
        }
        if i == 2 {
            state.board_3d = false;
        }
        if i == 3 {
            state.board_3d = true;
            state.camera = Camera::default();
            state.show_history = false;
            state.select(None);
            pointer(
                &mut state,
                &mut tree,
                &renderer,
                ButtonPressed(Left),
                Point::new(556., 580.),
            );
            pointer(
                &mut state,
                &mut tree,
                &renderer,
                CursorMoved { position: e4 },
                e4,
            );
            assert_eq!(state.selected_square, Some(12));
            cursor = mouse::Cursor::Available(e4);
        }
        let mut element = view(&state);
        tree.diff(element.as_widget());
        let size = Size::new(1024., 820.);
        let node = element.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        let mut messages = vec![];
        element.as_widget_mut().update(
            &mut tree,
            &iced::Event::Window(iced::window::Event::RedrawRequested(Instant::now())),
            Layout::new(&node),
            cursor,
            &renderer,
            &mut clipboard::Null,
            &mut Shell::new(&mut messages),
            &Rectangle::with_size(size),
        );
        assert!(messages.is_empty());
        element.as_widget().draw(
            &tree,
            &mut renderer,
            &theme,
            &iced_wgpu::core::renderer::Style {
                text_color: theme.palette().text,
            },
            Layout::new(&node),
            cursor,
            &Rectangle::with_size(size),
        );
        let bytes = renderer.screenshot(Size::new(1024, 820), 1., theme.palette().background);
        assert!(
            bytes
                .chunks_exact(4)
                .filter(|pixel| pixel[0] > 180 && pixel[1] > 100)
                .count()
                > 10000
        );
        image::save_buffer(
            format!("target/preview{i}.png"),
            &bytes,
            1024,
            820,
            image::ColorType::Rgba8,
        )
        .unwrap();
        iced_wgpu::core::Renderer::reset(&mut renderer, Rectangle::with_size(size));
    }
    pointer(&mut state, &mut tree, &renderer, ButtonReleased(Left), e4);
    assert_eq!(state.game.position.played_moves_stack.len(), 1);
    assert!(state.game.position.board.is_white_occupied(28));
}
