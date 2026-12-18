use super::*;

use iced::{mouse, Event, Renderer};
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
    renderer: &Renderer,
    event: Event,
    cursor: mouse::Cursor,
) -> Vec<Message> {
    let mut element = view(state);
    let mut tree = Tree::new(element.as_widget());
    let size = Size::new(1024., 820.);
    let node =
        element
            .as_widget_mut()
            .layout(&mut tree, renderer, &layout::Limits::new(Size::ZERO, size));
    let mut messages = vec![];
    element.as_widget_mut().update(
        &mut tree,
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
        &renderer("tiny-skia"),
        Event::Window(iced::window::Event::RedrawRequested(Instant::now())),
        mouse::Cursor::Unavailable,
    );
    assert_eq!(messages, [Message::SoftwareRenderer]);
    let _ = update(&mut state, messages[0].clone());
    assert!(!state.board_3d);
    assert!(!state.supports_3d);
}

#[test]
#[ignore = "Requires a wgpu adapter"]
fn render_preview() {
    let mut state = AppState::default();
    let mut renderer = renderer("wgpu");
    let click = |state: &AppState, x, y| {
        event(
            state,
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
    for i in 0..3 {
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
        let mut element = view(&state);
        let mut tree = Tree::new(element.as_widget());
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
            iced::mouse::Cursor::Unavailable,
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
            iced::mouse::Cursor::Unavailable,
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
}
