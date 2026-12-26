use futures::StreamExt;
use libwebrtc::data_channel::{DataChannel, DataChannelInit};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::video_frame::VideoFormatType;
use libwebrtc::video_frame::native::VideoFrameBufferExt;
use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::{ice_candidate::IceCandidate, peer_connection_factory::RtcConfiguration};
use libwebrtc::{peer_connection::*, peer_connection_factory::*};
use nokhwa::utils::CameraFormat;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use yuv::{BufferStoreMut, YuvPackedImage, YuvPlanarImageMut, yuyv422_to_yuv420};

#[derive(Serialize, Deserialize)]
struct ConnectionInvitation {
    sdp: String,
    candidates: Vec<Candidate>,
}

#[derive(Serialize, Deserialize)]
struct Candidate {
    mid: String,
    mline_index: i32,
    candidate: String,
}

fn main() {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([640.0, 480.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_resizable(false),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let _ = env_logger::builder().try_init();

    let rt = tokio::runtime::Runtime::new().unwrap();
    eframe::run_native(
        "Acute",
        options,
        Box::new(|cc| Ok(Box::new(rt.block_on(App::new(cc))))),
    )
    .unwrap();
}

use eframe::egui::{
    self, Color32, Key, Mesh, PointerButton, Pos2, Rect, Sense, Shape, Stroke, Vec2,
    ViewportBuilder, ViewportCommand, epaint::Vertex, pos2, vec2,
};

const MARGIN: f32 = 4.0;

struct App {
    client_texture: eframe::wgpu::Texture,
    client_texture_id: egui::TextureId,
    client_latest_frame: Arc<Mutex<Option<Vec<u8>>>>,

    camera_res: nokhwa::utils::Resolution,

    peer_texture: eframe::wgpu::Texture,
    peer_texture_id: egui::TextureId,
    peer_latest_frame: Arc<Mutex<Option<Vec<u8>>>>,

    shape: AppShape,
    color: AppColor,
    peer_shape: AppShape,
    peer_color: AppColor,

    ui_data_channel: DataChannel,
    ui_event_receiver: mpsc::UnboundedReceiver<UIEvent>,

    _camera: nokhwa::CallbackCamera,
    _factory: PeerConnectionFactory, // stored to keep audio stream stuff alive
    _peer_connection: PeerConnection,
}

#[derive(Serialize, Deserialize)]
enum UIEvent {
    ShapeChange(AppShape),
    ColorChange(AppColor),
}

#[derive(Serialize, Deserialize, Copy, Clone)]
enum AppShape {
    Heart,
    Star,
    Circle,
    Rect,
}

#[derive(Serialize, Deserialize, Copy, Clone)]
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
    async fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ideal_format_type =
            CameraFormat::new_from(640, 480, nokhwa::utils::FrameFormat::YUYV, 30);
        let requested = nokhwa::utils::RequestedFormat::new::<nokhwa::pixel_format::RgbAFormat>(
            nokhwa::utils::RequestedFormatType::Closest(ideal_format_type),
        );

        let video_source = NativeVideoSource::new(
            VideoResolution {
                width: 640,
                height: 480,
            },
            false,
        );

        let camera_candidates = nokhwa::query(nokhwa::utils::ApiBackend::Auto).unwrap();

        println!("Camera list:");
        camera_candidates
            .iter()
            .enumerate()
            .for_each(|(i, cand)| println!("{}. {}", i, cand.human_name()));
        println!("Which camera do you want? (Select by number)");

        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf).unwrap();
        let camera_choice: usize = buf.trim().parse().unwrap();

        let capture_source = video_source.clone();
        let client_latest_frame = Arc::new(Mutex::new(None));
        let ctx = cc.egui_ctx.clone();
        let local_frame = client_latest_frame.clone();

        let mut camera = nokhwa::CallbackCamera::new(
            camera_candidates[camera_choice].index().clone(),
            requested,
            move |buffer| {
                let res = buffer.resolution();
                let yuv_image = yuv::YuvPackedImage {
                    yuy: buffer.buffer(),
                    yuy_stride: res.width() * 2,
                    width: res.width(),
                    height: res.height(),
                };

                let i420_buf = yuyv422_to_i420_buf(&yuv_image);
                let webcam_frame = VideoFrame::new(VideoRotation::VideoRotation0, i420_buf);
                capture_source.capture_frame(&webcam_frame);

                let w = webcam_frame.buffer.as_ref().width();
                let h = webcam_frame.buffer.as_ref().height();
                let mut rgba_buf = vec![0; (w * h * 4) as usize];

                webcam_frame.buffer.to_argb(
                    VideoFormatType::ABGR,
                    &mut rgba_buf,
                    w * 4,
                    w as i32,
                    h as i32,
                );

                *local_frame.lock().unwrap() = Some(rgba_buf);
                ctx.request_repaint(); // wake egui for next frame
            },
        )
        .unwrap();

        let res = camera.resolution().unwrap();
        let render_state = cc.wgpu_render_state.as_ref().unwrap();

        let texture_descriptor = |label| eframe::wgpu::TextureDescriptor {
            label: Some(label),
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
        };

        let peer_descriptor = texture_descriptor("peer_webcam_texture");
        let client_descriptor = texture_descriptor("client_webcam_texture");

        let peer_texture = render_state.device.create_texture(&peer_descriptor);
        let view = peer_texture.create_view(&eframe::wgpu::TextureViewDescriptor::default());
        let peer_texture_id = render_state.renderer.write().register_native_texture(
            &render_state.device,
            &view,
            eframe::wgpu::FilterMode::Linear,
        );

        let client_texture = render_state.device.create_texture(&client_descriptor);
        let view = client_texture.create_view(&eframe::wgpu::TextureViewDescriptor::default());
        let client_texture_id = render_state.renderer.write().register_native_texture(
            &render_state.device,
            &view,
            eframe::wgpu::FilterMode::Linear,
        );

        let factory = PeerConnectionFactory::default();

        // WebRTC audio stuff
        assert!(
            factory.acquire_platform_adm(),
            "Failed to initialize audio devices."
        );

        println!("Available Microphones:");
        for i in 0..factory.recording_devices() {
            println!("{}. {}", i, factory.recording_device_name(i as u16));
        }

        println!("Which microphone do you want? (Select by number)");

        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf).unwrap();
        let mic_choice: u16 = buf.trim().parse().unwrap();
        factory.set_recording_device(mic_choice);

        println!("Available Speakers:");
        for i in 0..factory.playout_devices() {
            println!("{}. {}", i, factory.playout_device_name(i as u16));
        }

        println!("Which speaker do you want? (Select by number)");

        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf).unwrap();
        let speaker_choice: u16 = buf.trim().parse().unwrap();
        factory.set_playout_device(speaker_choice);

        factory.set_adm_playout_enabled(true);
        factory.set_adm_recording_enabled(true);
        // TODO figure out WebRTC noise cancellation,
        // automatic gain adjustments.

        let mut config = RtcConfiguration::default();
        config.ice_servers = vec![IceServer {
            urls: vec!["stun:stun1.l.google.com:19302".to_string()],
            username: "".into(),
            password: "".into(),
        }];
        config.continual_gathering_policy = ContinualGatheringPolicy::GatherOnce;
        config.ice_transport_type = IceTransportsType::All;
        config.enable_sctp_snap = false;

        let peer_connection = factory.create_peer_connection(config.clone()).unwrap();

        let (ice_tx, mut ice_rx) = mpsc::unbounded_channel::<IceCandidate>();
        let (ice_done_tx, ice_done_rx) = tokio::sync::oneshot::channel();
        let mut ice_done_tx = Some(ice_done_tx);

        peer_connection.on_ice_candidate(Some(Box::new(move |candidate| {
            ice_tx.send(candidate).unwrap();
        })));

        peer_connection.on_ice_gathering_state_change(Some(Box::new(move |state| {
            if state == IceGatheringState::Complete {
                // trick to prove to compiler that there's only one send over this channel
                if let Some(tx) = ice_done_tx.take() {
                    tx.send(()).unwrap();
                }
            }
        })));

        peer_connection.on_connection_state_change(Some(Box::new(move |state| {
            if state == PeerConnectionState::Connected {
                println!("Connected!");
            }
        })));

        let (dc_tx, mut dc_rx) = mpsc::unbounded_channel::<DataChannel>();

        peer_connection.on_data_channel(Some(Box::new(move |dc| {
            dc_tx.send(dc).unwrap();
        })));

        // clone is required. we push frames to original video_source
        let video_track = libwebrtc::media_stream_track::MediaStreamTrack::Video(
            factory.create_video_track("webcam", video_source.clone()),
        );
        peer_connection.add_track(video_track, &["0"]).unwrap();

        let audio_track = libwebrtc::media_stream_track::MediaStreamTrack::Audio(
            factory.create_device_audio_track("microphone"),
        );
        peer_connection.add_track(audio_track, &["0"]).unwrap();

        let rt = tokio::runtime::Handle::current();
        let peer_latest_frame = Arc::new(Mutex::new(None));
        let ctx = cc.egui_ctx.clone();
        let remote_frame = peer_latest_frame.clone();

        peer_connection.on_track(Some(Box::new(move |event| {
            println!("received track");
            if let libwebrtc::media_stream_track::MediaStreamTrack::Video(track) = event.track {
                let latest_frame = remote_frame.clone();
                let ctx = ctx.clone();

                rt.spawn(async move {
                    let mut frame_counter = 0;
                    let mut stream = libwebrtc::video_stream::native::NativeVideoStream::new(track);
                    while let Some(frame) = stream.next().await {
                        println!(
                            "received frame {}x{}, {}",
                            frame.buffer.width(),
                            frame.buffer.height(),
                            frame_counter
                        );
                        frame_counter += 1;

                        let w = frame.buffer.width();
                        let h = frame.buffer.height();
                        let mut rgba_buf = vec![0; (w * h * 4) as usize];

                        frame.buffer.to_argb(
                            VideoFormatType::ABGR,
                            &mut rgba_buf,
                            w * 4,
                            w as i32,
                            h as i32,
                        );

                        *latest_frame.lock().unwrap() = Some(rgba_buf);
                        ctx.request_repaint(); // wake egui for next frame
                    }
                });
            }
        })));

        println!("Initiating (i) or receiving (r)?");
        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf).unwrap();
        let answer = buf.trim();

        // need UI state data channel to exist (but hold different values) in both branches
        let ui_data_channel = if answer == "i" {
            let dc = peer_connection
                .create_data_channel("ui-state", DataChannelInit::default())
                .unwrap();

            let offer = peer_connection
                .create_offer(OfferOptions {
                    offer_to_receive_video: Some(true),
                    offer_to_receive_audio: Some(true),
                    ..Default::default()
                })
                .await
                .unwrap();

            peer_connection
                .set_local_description(offer.clone())
                .await
                .unwrap();

            ice_done_rx.await.unwrap();
            let mut ice_candidates = Vec::new();

            while let Ok(candidate) = ice_rx.try_recv() {
                ice_candidates.push(candidate);
            }

            let offer = ConnectionInvitation {
                sdp: offer.to_string(),
                candidates: ice_candidates
                    .iter()
                    .map(|c| Candidate {
                        mid: c.sdp_mid(),
                        mline_index: c.sdp_mline_index(),
                        candidate: c.candidate(),
                    })
                    .collect(),
            };
            println!("Your offer: {}", serde_json::to_string(&offer).unwrap());

            println!("Enter the name of the file with the other user's answer.");
            buf.clear();
            std::io::stdin().read_line(&mut buf).unwrap();
            let ser_ans = std::fs::read_to_string(buf.trim()).unwrap();
            let answer: ConnectionInvitation = serde_json::from_str(&ser_ans).unwrap();
            let sdp = SessionDescription::parse(&answer.sdp, SdpType::Answer).unwrap();

            peer_connection.set_remote_description(sdp).await.unwrap();

            for candidate in answer.candidates {
                let ice = IceCandidate::parse(
                    &candidate.mid,
                    candidate.mline_index,
                    &candidate.candidate,
                )
                .unwrap();

                peer_connection.add_ice_candidate(ice).await.unwrap();
            }

            dc
        } else if answer == "r" {
            println!("Enter the name of the file with the other user's offer.");
            buf.clear();
            std::io::stdin().read_line(&mut buf).unwrap();
            let ser_off = std::fs::read_to_string(buf.trim()).unwrap();
            let offer: ConnectionInvitation = serde_json::from_str(&ser_off).unwrap();
            let sdp = SessionDescription::parse(&offer.sdp, SdpType::Offer).unwrap();

            peer_connection.set_remote_description(sdp).await.unwrap();

            for candidate in offer.candidates {
                let ice = IceCandidate::parse(
                    &candidate.mid,
                    candidate.mline_index,
                    &candidate.candidate,
                )
                .unwrap();

                peer_connection.add_ice_candidate(ice).await.unwrap();
            }

            let answer = peer_connection
                .create_answer(AnswerOptions::default())
                .await
                .unwrap();
            peer_connection
                .set_local_description(answer.clone())
                .await
                .unwrap();

            ice_done_rx.await.unwrap();
            let mut ice_candidates = Vec::new();

            while let Ok(candidate) = ice_rx.try_recv() {
                ice_candidates.push(candidate);
            }

            let answer = ConnectionInvitation {
                sdp: answer.to_string(),
                candidates: ice_candidates
                    .iter()
                    .map(|c| Candidate {
                        mid: c.sdp_mid(),
                        mline_index: c.sdp_mline_index(),
                        candidate: c.candidate(),
                    })
                    .collect(),
            };

            println!("Your answer: {}", serde_json::to_string(&answer).unwrap());

            dc_rx.recv().await.unwrap()
        } else {
            std::process::exit(0);
        };

        let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UIEvent>();
        let ctx = cc.egui_ctx.clone();

        ui_data_channel.on_message(Some(Box::new(move |buffer| {
            if let Ok(event) = serde_json::from_slice(buffer.data) {
                let _ = ui_tx.send(event);
                ctx.request_repaint();
            }
        })));

        camera.open_stream().unwrap();

        App {
            _camera: camera,
            _peer_connection: peer_connection,
            _factory: factory,
            camera_res: res,

            client_texture,
            client_texture_id,
            client_latest_frame,

            peer_texture,
            peer_texture_id,
            peer_latest_frame,

            shape: AppShape::Circle,
            color: AppColor::Pink,
            peer_shape: AppShape::Circle,
            peer_color: AppColor::Pink,

            ui_data_channel,
            ui_event_receiver: ui_rx,
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn logic(&mut self, _ctx: &egui::Context, frame: &mut eframe::Frame) {
        let res = self.camera_res;

        let peer_next_frame = self.peer_latest_frame.lock().unwrap().take();
        if let Some(frame_data) = peer_next_frame {
            frame.wgpu_render_state().unwrap().queue.write_texture(
                eframe::wgpu::TexelCopyTextureInfo {
                    texture: &self.peer_texture,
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

        let client_next_frame = self.client_latest_frame.lock().unwrap().take();
        if let Some(frame_data) = client_next_frame {
            frame.wgpu_render_state().unwrap().queue.write_texture(
                eframe::wgpu::TexelCopyTextureInfo {
                    texture: &self.client_texture,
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

        while let Ok(event) = self.ui_event_receiver.try_recv() {
            match event {
                UIEvent::ShapeChange(shape) => self.peer_shape = shape,
                UIEvent::ColorChange(color) => self.peer_color = color,
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let rect = ui.max_rect();
        let (peer_center, peer_outline) = match self.peer_shape {
            AppShape::Circle => circle(rect.shrink(MARGIN)),
            AppShape::Star => star(rect.shrink(MARGIN)),
            AppShape::Rect => rectangle(rect.shrink(MARGIN)),
            AppShape::Heart => heart(rect.shrink(MARGIN)),
        };

        let (client_center, client_outline) = match self.shape {
            AppShape::Circle => circle(rect.shrink(MARGIN) / 2.0),
            AppShape::Star => star(rect.shrink(MARGIN) / 2.0),
            AppShape::Rect => rectangle(rect.shrink(MARGIN) / 2.0),
            AppShape::Heart => heart(rect.shrink(MARGIN) / 2.0),
        };

        let tex_size = vec2(
            self.camera_res.width() as f32,
            self.camera_res.height() as f32,
        );

        ui.painter().add(textured(
            peer_center,
            &peer_outline,
            self.peer_texture_id,
            tex_size,
        ));
        ui.painter().add(Shape::closed_line(
            peer_outline.clone(),
            Stroke::new(MARGIN, self.peer_color.to_color()),
        ));

        ui.painter().add(textured(
            client_center,
            &client_outline,
            self.client_texture_id,
            tex_size,
        ));
        ui.painter().add(Shape::closed_line(
            client_outline.clone(),
            Stroke::new(MARGIN, self.color.to_color()),
        ));

        let drag = ui.interact(rect, ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.drag_started_by(PointerButton::Primary) {
            let origin = ui.ctx().input(|i| i.pointer.press_origin());
            if origin.is_some_and(|p| contains(&peer_outline, p)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }

        let button_pos = peer_center + vec2(0.0, -150.0);
        let button = Rect::from_center_size(button_pos, vec2(90.0, 32.0));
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
            };
            let shape_event_data = serde_json::to_vec(&UIEvent::ShapeChange(self.shape)).unwrap();
            self.ui_data_channel.send(&shape_event_data, false).unwrap();
        }

        if ui.ctx().input(|i| i.key_pressed(Key::Comma)) {
            self.color = match self.color {
                AppColor::Pink => AppColor::Yellow,
                AppColor::Yellow => AppColor::Purple,
                AppColor::Purple => AppColor::Pink,
            };
            let color_event_data = serde_json::to_vec(&UIEvent::ColorChange(self.color)).unwrap();
            self.ui_data_channel.send(&color_event_data, false).unwrap();
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self._peer_connection.close();
        self._factory.release_platform_adm();
    }
}

fn yuyv422_to_i420_buf(img: &YuvPackedImage<u8>) -> I420Buffer {
    let mut i420_buf = I420Buffer::new(img.width, img.height);
    let (y_buf, u_buf, v_buf) = i420_buf.data_mut();

    let uv_width = img.width.div_ceil(2);

    let mut planar_dst = YuvPlanarImageMut {
        y_plane: BufferStoreMut::Borrowed(y_buf),
        y_stride: img.width,
        u_plane: BufferStoreMut::Borrowed(u_buf),
        u_stride: uv_width,
        v_plane: BufferStoreMut::Borrowed(v_buf),
        v_stride: uv_width,
        width: img.width,
        height: img.height,
    };

    yuyv422_to_yuv420(&mut planar_dst, img).unwrap();
    i420_buf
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
