use futures::StreamExt;
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::{
    data_channel::{DataChannel, DataChannelInit},
    ice_candidate::IceCandidate,
    peer_connection_factory::RtcConfiguration,
};
use libwebrtc::{peer_connection::*, peer_connection_factory::*};
use nokhwa::utils::CameraFormat;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio;
use tokio::sync::mpsc;

#[tokio::main]
async fn main() {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([400.0, 370.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_resizable(false),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let _ = env_logger::builder().try_init();
    let factory = PeerConnectionFactory::default();

    let mut config = RtcConfiguration::default();
    config.ice_servers = vec![IceServer {
        urls: vec!["stun:stun1.l.google.com:19302".to_string()],
        username: "".into(),
        password: "".into(),
    }];
    config.continual_gathering_policy = ContinualGatheringPolicy::GatherOnce;
    config.ice_transport_type = IceTransportsType::All;
    config.enable_sctp_snap = false;

    let bob = factory.create_peer_connection(config.clone()).unwrap();
    let alice = factory.create_peer_connection(config.clone()).unwrap();

    let (bob_ice_tx, mut bob_ice_rx) = mpsc::unbounded_channel::<IceCandidate>();
    let (alice_ice_tx, mut alice_ice_rx) = mpsc::unbounded_channel::<IceCandidate>();
    let (alice_dc_tx, mut alice_dc_rx) = mpsc::unbounded_channel::<DataChannel>();

    bob.on_ice_candidate(Some(Box::new(move |candidate| {
        bob_ice_tx.send(candidate).unwrap();
    })));

    alice.on_ice_candidate(Some(Box::new(move |candidate| {
        alice_ice_tx.send(candidate).unwrap();
    })));

    alice.on_data_channel(Some(Box::new(move |dc| {
        alice_dc_tx.send(dc).unwrap();
    })));

    let bob_dc = bob
        .create_data_channel("test_dc", DataChannelInit::default())
        .unwrap();

    let bob_video_source = NativeVideoSource::new(
        VideoResolution {
            width: 640,
            height: 480,
        },
        false,
    );

    // clone is required, we push frames to original source
    let bob_video_track = libwebrtc::media_stream_track::MediaStreamTrack::Video(
        factory.create_video_track("label TODO", bob_video_source.clone()),
    );
    bob.add_track(bob_video_track, &["0"]).unwrap();

    let rt = tokio::runtime::Handle::current();
    let mut bob_frame_counter = 0;
    alice.on_track(Some(Box::new(move |event| {
        println!("alice received track");
        if let libwebrtc::media_stream_track::MediaStreamTrack::Video(track) = event.track {
            rt.spawn(async move {
                let mut stream = libwebrtc::video_stream::native::NativeVideoStream::new(track);
                while let Some(frame) = stream.next().await {
                    println!(
                        "alice received frame {}x{}, {}",
                        frame.buffer.width(),
                        frame.buffer.height(),
                        bob_frame_counter
                    );
                    bob_frame_counter += 1;
                }
            });
        }
    })));

    let offer = bob
        .create_offer(OfferOptions {
            offer_to_receive_video: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    println!("Bob offer: {:?}", offer);
    bob.set_local_description(offer.clone()).await.unwrap();
    alice.set_remote_description(offer).await.unwrap();

    let alice_video_source = NativeVideoSource::new(
        VideoResolution {
            width: 640,
            height: 480,
        },
        false,
    );

    let alice_video_track = libwebrtc::media_stream_track::MediaStreamTrack::Video(
        factory.create_video_track("label TODO", alice_video_source.clone()),
    );
    alice.add_track(alice_video_track, &["0"]).unwrap();

    let mut alice_frame_counter = 0;
    let rt2 = tokio::runtime::Handle::current();
    bob.on_track(Some(Box::new(move |event| {
        println!("bob received track");
        if let libwebrtc::media_stream_track::MediaStreamTrack::Video(track) = event.track {
            rt2.spawn(async move {
                let mut stream = libwebrtc::video_stream::native::NativeVideoStream::new(track);
                while let Some(frame) = stream.next().await {
                    println!(
                        "bob received frame {}x{}, {}",
                        frame.buffer.width(),
                        frame.buffer.height(),
                        alice_frame_counter
                    );
                    alice_frame_counter += 1;
                }
            });
        }
    })));

    let answer = alice.create_answer(AnswerOptions::default()).await.unwrap();
    println!("Alice answer: {:?}", answer);
    alice.set_local_description(answer.clone()).await.unwrap();
    bob.set_remote_description(answer).await.unwrap();

    let bob_ice = bob_ice_rx.recv().await.unwrap();
    let alice_ice = alice_ice_rx.recv().await.unwrap();

    bob.add_ice_candidate(alice_ice).await.unwrap();
    alice.add_ice_candidate(bob_ice).await.unwrap();

    let (data_tx, mut data_rx) = mpsc::unbounded_channel::<String>();
    let alice_dc = alice_dc_rx.recv().await.unwrap();
    alice_dc.on_message(Some(Box::new(move |buffer| {
        data_tx
            .send(String::from_utf8_lossy(buffer.data).to_string())
            .unwrap();
    })));

    println!("Bob sent: 'This is a test'");
    bob_dc.send(b"This is a test", true).unwrap();
    assert_eq!(data_rx.recv().await.unwrap(), "This is a test");
    println!("Alice received: 'This is a test'");

    for _ in 0..1_000 {
        bob_video_source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(
            libwebrtc::video_frame::VideoRotation::VideoRotation0,
            libwebrtc::video_frame::I420Buffer::new_black(640, 480),
        ));
        alice_video_source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(
            libwebrtc::video_frame::VideoRotation::VideoRotation0,
            libwebrtc::video_frame::I420Buffer::new_black(640, 480),
        ));
        thread::sleep(Duration::from_millis(1));
    }

    alice.close();
    bob.close();

    eframe::run_native("Acute", options, Box::new(|cc| Ok(Box::new(App::new(cc))))).unwrap();
}

use eframe::egui::{
    self, Color32, Key, Mesh, PointerButton, Pos2, Rect, Sense, Shape, Stroke, Vec2,
    ViewportBuilder, ViewportCommand, epaint::Vertex, pos2, vec2,
};

const MARGIN: f32 = 4.0;

struct App {
    camera_res: nokhwa::utils::Resolution,
    texture: eframe::wgpu::Texture,
    texture_id: egui::TextureId,
    latest_frame: Arc<Mutex<Option<Vec<u8>>>>,
    shape: AppShape,
    fill_color: AppColor,

    _camera: nokhwa::CallbackCamera,
    _last_frame_timestamp: Arc<Mutex<Instant>>,
}

enum AppShape {
    Heart,
    Star,
    Circle,
    Rect,
}

enum AppColor {
    Pink,
    Yellow,
    Purple,
}

impl AppColor {
    fn to_color(&self) -> Color32 {
        match self {
            AppColor::Pink => Color32::from_rgb(255, 99, 197),
            AppColor::Yellow => Color32::from_rgb(254, 234, 131),
            AppColor::Purple => Color32::from_rgb(132, 50, 255),
        }
    }
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // first camera in system
        let index = nokhwa::utils::CameraIndex::Index(0);
        // request a sufficient camera
        let ideal_format_type =
            CameraFormat::new_from(640, 480, nokhwa::utils::FrameFormat::YUYV, 30);
        let requested = nokhwa::utils::RequestedFormat::new::<nokhwa::pixel_format::RgbAFormat>(
            nokhwa::utils::RequestedFormatType::Closest(ideal_format_type),
        );

        let latest_frame = Arc::new(Mutex::new(None));
        let ctx = cc.egui_ctx.clone();
        let latest_frame_ptr = latest_frame.clone();

        let _last_frame_timestamp = Arc::new(Mutex::new(Instant::now()));
        let last_frame_timestamp_ptr = _last_frame_timestamp.clone();

        // make the camera
        let mut camera = nokhwa::CallbackCamera::new(index, requested, move |buffer| {
            let res = buffer.resolution();
            let mut rgba = vec![0; (res.width() * res.height() * 4) as usize];
            let yuv_image = yuv::YuvPackedImage {
                yuy: buffer.buffer(),
                yuy_stride: res.width() * 2,
                width: res.width(),
                height: res.height(),
            };

            // TODO should branch based on camera output? yuyv vs mjpeg, and default to slower pass
            if yuv::yuyv422_to_rgba(
                &yuv_image,
                &mut rgba,
                res.width() * 4,
                yuv::YuvRange::Full,
                yuv::YuvStandardMatrix::Bt709,
            )
            .is_ok()
            {
                *latest_frame_ptr.lock().unwrap() = Some(rgba);

                let current_timestamp = Instant::now();
                let since_last_timestamp =
                    Instant::now().duration_since(*last_frame_timestamp_ptr.lock().unwrap());
                #[cfg(debug_assertions)]
                println!(
                    "been {:?}, approx. FPS {}",
                    since_last_timestamp.as_millis(),
                    since_last_timestamp.as_secs_f64().recip().round()
                );
                *last_frame_timestamp_ptr.lock().unwrap() = current_timestamp;

                ctx.request_repaint(); // wake egui for the new frame
            }
        })
        .unwrap();

        let res = camera.resolution().unwrap();
        let render_state = cc.wgpu_render_state.as_ref().unwrap();

        let texture = render_state
            .device
            .create_texture(&eframe::wgpu::TextureDescriptor {
                label: Some("webcam_texture"),
                size: eframe::wgpu::Extent3d {
                    width: res.width(),
                    height: res.height(),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: eframe::wgpu::TextureDimension::D2,
                format: eframe::wgpu::TextureFormat::Rgba8Unorm,
                usage: eframe::wgpu::TextureUsages::TEXTURE_BINDING
                    | eframe::wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });

        let view = texture.create_view(&eframe::wgpu::TextureViewDescriptor::default());
        let texture_id = render_state.renderer.write().register_native_texture(
            &render_state.device,
            &view,
            eframe::wgpu::FilterMode::Linear,
        );

        camera.open_stream().unwrap();

        App {
            _camera: camera,
            camera_res: res,
            texture: texture,
            texture_id: texture_id,
            latest_frame,
            _last_frame_timestamp,
            shape: AppShape::Circle,
            fill_color: AppColor::Pink,
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn logic(&mut self, _ctx: &egui::Context, frame: &mut eframe::Frame) {
        let res = self.camera_res;
        let next_frame = self.latest_frame.lock().unwrap();
        if let Some(frame_data) = &*next_frame {
            frame.wgpu_render_state().unwrap().queue.write_texture(
                eframe::wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: eframe::wgpu::Origin3d::ZERO,
                    aspect: eframe::wgpu::TextureAspect::All,
                },
                &frame_data,
                eframe::wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * res.width()),
                    rows_per_image: Some(res.height()),
                },
                eframe::wgpu::Extent3d {
                    width: res.width(),
                    height: res.height(),
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let rect = ui.max_rect();
        let (center, outline) = match self.shape {
            AppShape::Circle => circle(rect.shrink(MARGIN)),
            AppShape::Star => star(rect.shrink(MARGIN)),
            AppShape::Rect => rectangle(rect.shrink(MARGIN)),
            AppShape::Heart => heart(rect.shrink(MARGIN)),
        };

        let tex_size = vec2(
            self.camera_res.width() as f32,
            self.camera_res.height() as f32,
        );
        ui.painter()
            .add(textured(center, &outline, self.texture_id, tex_size));
        ui.painter().add(Shape::closed_line(
            outline.clone(),
            Stroke::new(MARGIN, self.fill_color.to_color()),
        ));

        let drag = ui.interact(rect, ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.drag_started_by(PointerButton::Primary) {
            let origin = ui.ctx().input(|i| i.pointer.press_origin());
            if origin.is_some_and(|p| contains(&outline, p)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }

        let button = Rect::from_center_size(center, vec2(90.0, 32.0));
        let close = ui.put(button, egui::Button::new("Close")).clicked();

        if close || ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }

        if ui.ctx().input(|i| i.key_pressed(Key::Space)) {
            // alternate!
            self.shape = match self.shape {
                AppShape::Circle => AppShape::Star,
                AppShape::Star => AppShape::Rect,
                AppShape::Rect => AppShape::Heart,
                AppShape::Heart => AppShape::Circle,
            }
        }

        if ui.ctx().input(|i| i.key_pressed(Key::Comma)) {
            self.fill_color = match self.fill_color {
                AppColor::Pink => AppColor::Yellow,
                AppColor::Yellow => AppColor::Purple,
                AppColor::Purple => AppColor::Pink,
            }
        }
    }
}

// Temporary slop geometry:

/// Heart outline fitted inside `rect`, plus an interior point that can see
/// every edge (which is what makes the triangle fan in `fill` valid).
fn heart(rect: Rect) -> (Pos2, Vec<Pos2>) {
    const N: usize = 160;
    // Extents of the curve below, with y pointing down.
    const WIDTH: f32 = 32.0;
    const TOP: f32 = -11.93;
    const BOTTOM: f32 = 17.0;

    let scale = (rect.width() / WIDTH).min(rect.height() / (BOTTOM - TOP));
    let center = pos2(
        rect.center().x,
        rect.center().y - scale * (TOP + BOTTOM) / 2.0,
    );

    let outline = (0..N)
        .map(|i| {
            let t = i as f32 / N as f32 * std::f32::consts::TAU;
            let x = 16.0 * t.sin().powi(3);
            let y =
                13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
            center + vec2(x, -y) * scale
        })
        .collect();

    (center, outline)
}

fn rectangle(rect: Rect) -> (Pos2, Vec<Pos2>) {
    let outline = vec![
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    (rect.center(), outline)
}

/// Largest circle centered in `rect`.
fn circle(rect: Rect) -> (Pos2, Vec<Pos2>) {
    const N: usize = 96;
    let center = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;

    let outline = (0..N)
        .map(|i| {
            let t = i as f32 / N as f32 * std::f32::consts::TAU;
            center + vec2(t.cos(), t.sin()) * r
        })
        .collect();

    (center, outline)
}

/// Five-pointed star, point up, inscribed in the largest circle centered in `rect`.
fn star(rect: Rect) -> (Pos2, Vec<Pos2>) {
    const POINTS: usize = 5;
    // Inner/outer radius ratio of a regular pentagram.
    const INNER: f32 = 0.382;

    let center = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;

    let outline = (0..2 * POINTS)
        .map(|i| {
            let t = i as f32 / (2 * POINTS) as f32 * std::f32::consts::TAU;
            let radius = if i % 2 == 0 { r } else { r * INNER };
            // Start at the top (−y is up in screen space).
            center + vec2(t.sin(), -t.cos()) * radius
        })
        .collect();

    (center, outline)
}

/// Triangle fan like `fill`, with the texture mapped to cover the shape's
/// bounding box while preserving its aspect ratio.
fn textured(center: Pos2, outline: &[Pos2], tex: egui::TextureId, tex_size: Vec2) -> Shape {
    let bounds = Rect::from_points(outline);
    let scale = (bounds.width() / tex_size.x).max(bounds.height() / tex_size.y);
    let img = Rect::from_center_size(bounds.center(), tex_size * scale);

    let uv = |p: Pos2| {
        let t = (p - img.min) / img.size();
        pos2(1.0 - t.x, t.y)
    };

    let mut mesh = Mesh::with_texture(tex);
    for p in std::iter::once(center).chain(outline.iter().copied()) {
        mesh.vertices.push(Vertex {
            pos: p,
            uv: uv(p),
            color: Color32::WHITE,
        });
    }
    let n = outline.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    Shape::mesh(mesh)
}

/// Even-odd point-in-polygon test.
fn contains(outline: &[Pos2], p: Pos2) -> bool {
    let mut inside = false;
    let mut a = outline[outline.len() - 1];
    for &b in outline {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        a = b;
    }
    inside
}
