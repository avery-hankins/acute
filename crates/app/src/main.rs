use libwebrtc::prelude::*;
use libwebrtc::{
    peer_connection_factory::native::PeerConnectionFactoryExt,
    video_frame::native::VideoFrameBufferExt, video_source::native::NativeVideoSource,
};

use anyhow::{Result, anyhow};
use eframe::egui::{
    self, Color32, Key, PointerButton, Rect, Sense, Shape, Stroke, ViewportBuilder,
    ViewportCommand, vec2,
};
use futures::{SinkExt, StreamExt};
use nokhwa::Buffer;
use nokhwa::utils::CameraFormat;
use serde::{Deserialize, Serialize};
use std::env;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use yuv::{BufferStoreMut, YuvPackedImage, YuvPlanarImageMut, yuyv422_to_yuv420};

use acute_core::ClientMessage::{CreateRoom, JoinRoom};
use acute_core::ToMessage;

mod geometry;
mod signaling;

fn main() {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([640.0, 480.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_resizable(false)
            .with_always_on_top(),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let _ = env_logger::builder().try_init();

    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Couldn't acquire OS resources to create async runtime.");
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = eframe::run_native(
        "Acute",
        options,
        Box::new(|cc| Ok(Box::new(rt.block_on(App::new(cc))?))),
    ) {
        eprintln!("Encountered error in window creation process: {e}");
        std::process::exit(1);
    }
}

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

    factory: PeerConnectionFactory, // stored to keep audio stream stuff alive
    peer_connection: PeerConnection,

    _camera: nokhwa::CallbackCamera,
}

#[derive(Serialize, Deserialize)]
enum UIEvent {
    ShapeChange(AppShape),
    ColorChange(AppColor),
    StopCall,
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
    fn to_color(self) -> Color32 {
        match self {
            AppColor::Pink => Color32::from_rgb(255, 99, 197),
            AppColor::Yellow => Color32::from_rgb(254, 234, 131),
            AppColor::Purple => Color32::from_rgb(132, 50, 255),
        }
    }
}

fn choose_device(kind: &str, names: &[String]) -> Result<usize> {
    let mut device_choice: usize;

    if names.is_empty() {
        Err(anyhow!("{kind} list is empty."))?;
    }

    loop {
        let mut buf = String::new();

        println!("Available {kind}s:");
        for (i, name) in names.iter().enumerate() {
            println!("{i}. {name}");
        }

        println!("Which {kind} do you want? (Select by number)");
        match std::io::stdin().read_line(&mut buf) {
            Ok(0) => Err(anyhow!("Can't read from stdin."))?,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("Invalid data. Did you input non-UTF-8 characters?");
                continue;
            }
            Err(e) => {
                Err(e)?;
            }
        }

        device_choice = match buf.trim().parse() {
            Ok(choice) => choice,
            Err(e) => {
                eprintln!("Failed to parse value. Did you input a number?");
                eprintln!("{e}");
                continue;
            }
        };

        if device_choice >= names.len() {
            eprintln!("Device index is too high.");
            continue;
        }

        break;
    }

    Ok(device_choice)
}

/// For use in constructing the `nokhwa::CallbackCamera`
fn camera_callback(buffer: &Buffer) -> (VideoFrame<I420Buffer>, Vec<u8>) {
    let res = buffer.resolution();
    let yuv_image = yuv::YuvPackedImage {
        yuy: buffer.buffer(),
        yuy_stride: res.width() * 2,
        width: res.width(),
        height: res.height(),
    };

    let i420_buf = yuyv422_to_i420_buf(&yuv_image);
    let webcam_frame = VideoFrame::new(VideoRotation::VideoRotation0, i420_buf);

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

    (webcam_frame, rgba_buf)
}

impl App {
    async fn new(
        cc: &eframe::CreationContext<'_>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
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

        let camera_candidates = nokhwa::query(nokhwa::utils::ApiBackend::Auto)?;

        let client_latest_frame = Arc::new(Mutex::new(None));

        let mut camera = loop {
            let cameras: Vec<String> = camera_candidates
                .iter()
                .map(nokhwa::utils::CameraInfo::human_name)
                .collect();
            let camera_idx = choose_device("camera", &cameras)?;

            let capture_source = video_source.clone();
            let ctx = cc.egui_ctx.clone();
            let local_frame = client_latest_frame.clone();

            let camera = match nokhwa::CallbackCamera::new(
                camera_candidates[camera_idx].index().clone(),
                requested,
                move |buffer| {
                    let (webcam_frame, rgba_buf) = camera_callback(&buffer);
                    capture_source.capture_frame(&webcam_frame);
                    *local_frame.lock().expect("Should be able to acquire lock.") = Some(rgba_buf);
                    ctx.request_repaint(); // wake egui for next frame
                },
            ) {
                Ok(camera) => camera,
                Err(e) => {
                    eprintln!("Couldn't initialize camera! Is this a valid device?");
                    eprintln!("{e}");

                    continue;
                }
            };

            break camera;
        };

        let res = camera
            .resolution()
            .expect("Should be able to get resolution of valid camera.");
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("Rendering with wgpu should allow acquisition of render state.");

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

        // connect to signaling server
        let addr = env::args()
            .nth(1)
            .unwrap_or_else(|| "ws://127.0.0.1:9001".to_string());
        let (mut ws_stream, _response) = match connect_async(addr).await {
            Ok(x) => x,
            Err(e) => {
                eprintln!("Failed to connect to signaling server.
                    Make sure you specified the correct IP address, othewise the server might be offline.
                    Connections can not be made without this server.");
                eprintln!("{e}");
                std::process::exit(1);
            }
        };

        let factory = PeerConnectionFactory::default();

        // WebRTC audio stuff
        assert!(
            factory.acquire_platform_adm(),
            "Failed to initialize audio devices."
        );

        let mics: Vec<String> = (0..factory.recording_devices())
            .map(|i| factory.recording_device_name(i as u16))
            .collect();
        loop {
            let mic_idx = choose_device("microphone", &mics)?;
            if factory.set_recording_device(mic_idx as u16) {
                break;
            }

            eprintln!("Failed to set recording device.");
        }

        let speakers: Vec<String> = (0..factory.playout_devices())
            .map(|i| factory.playout_device_name(i as u16))
            .collect();
        loop {
            let speaker_idx = choose_device("speaker", &speakers)?;
            if factory.set_playout_device(speaker_idx as u16) {
                break;
            }

            eprintln!("Failed to set playout device.");
        }

        factory.set_adm_playout_enabled(true);
        factory.set_adm_recording_enabled(true);
        // TODO figure out WebRTC noise cancellation,
        // automatic gain adjustments.

        let mut config = RtcConfiguration::default();
        config.ice_servers = vec![IceServer {
            urls: vec!["stun:stun1.l.google.com:19302".to_string()],
            username: String::new(),
            password: String::new(),
        }];
        config.continual_gathering_policy = ContinualGatheringPolicy::GatherOnce;
        config.ice_transport_type = IceTransportsType::All;
        config.enable_sctp_snap = false;

        let peer_connection = factory.create_peer_connection(config.clone())?;

        let (neg_tx, mut neg_rx) = mpsc::unbounded_channel();
        peer_connection.on_negotiation_needed(Some(Box::new(move |_event_id| {
            // Generally safe to drop errs, they can occur when pc outlives
            // the tokio::select! loop.
            if let Err(e) = neg_tx.send(()) {
                eprintln!("{e}");
            }
        })));

        let (ice_tx, mut ice_rx) = mpsc::unbounded_channel::<IceCandidate>();

        peer_connection.on_ice_candidate(Some(Box::new(move |candidate| {
            if let Err(e) = ice_tx.send(candidate) {
                eprintln!("{e}");
            }
        })));

        peer_connection.on_connection_state_change(Some(Box::new(move |state| {
            if state == PeerConnectionState::Connected {
                println!("Connected!");
            }
        })));

        // clone is required. we push frames to original video_source
        let video_track = libwebrtc::media_stream_track::MediaStreamTrack::Video(
            factory.create_video_track("webcam", video_source.clone()),
        );
        peer_connection.add_track(video_track, &["0"])?;

        let audio_track = libwebrtc::media_stream_track::MediaStreamTrack::Audio(
            factory.create_device_audio_track("microphone"),
        );
        peer_connection.add_track(audio_track, &["0"])?;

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
                    let mut stream = libwebrtc::video_stream::native::NativeVideoStream::new(track);
                    while let Some(frame) = stream.next().await {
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

                        *latest_frame
                            .lock()
                            .expect("Should be able to acquire lock.") = Some(rgba_buf);
                        ctx.request_repaint(); // wake egui for next frame
                    }
                });
            }
        })));

        let room_choice = loop {
            println!("Create (c) room or Join (j) room?");
            let mut buf = String::new();
            match std::io::stdin().read_line(&mut buf) {
                Ok(0) => Err(anyhow!("Can't read from stdin."))?,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    eprintln!("Invalid data. Did you input non-UTF-8 characters?");
                    continue;
                }
                Err(e) => {
                    Err(e)?;
                }
            }
            let answer = buf.trim();
            let room_choice = match answer {
                "c" => CreateRoom,
                "j" => {
                    println!("Enter room code:");
                    let mut buf = String::new();
                    match std::io::stdin().read_line(&mut buf) {
                        Ok(0) => Err(anyhow!("Can't read from stdin."))?,
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                            eprintln!("Invalid data. Did you input non-UTF-8 characters?");
                            continue;
                        }
                        Err(e) => {
                            Err(e)?;
                        }
                    }
                    let code = buf.trim();

                    JoinRoom(code.to_string())
                }
                _ => {
                    eprintln!("Incorrect option: {answer}, needed \"c\" or \"j\"");
                    continue;
                }
            };

            break room_choice;
        };

        let ui_data_channel = peer_connection
            .create_data_channel(
                "ui-state",
                DataChannelInit {
                    negotiated: true,
                    id: 0,
                    ..Default::default()
                },
            )
            .expect("Data channel should be able to be created with valid configuration.");

        let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UIEvent>();
        let ctx = cc.egui_ctx.clone();

        ui_data_channel.on_message(Some(Box::new(move |buffer| {
            if let Ok(event) = serde_json::from_slice(buffer.data) {
                // TODO in the future, propagate this on an unbounded_channel to show in the UI?

                if let Err(e) = ui_tx.send(event) {
                    eprintln!("Error receiving UI event.");
                    eprintln!("{e}");
                }
                ctx.request_repaint();
            }
        })));

        let pc = peer_connection.clone();

        tokio::spawn(async move {
            if ws_stream.send(room_choice.to_message()).await.is_err() {
                return;
            }
            let _ = signaling::signaling_loop(pc, &mut ws_stream, &mut ice_rx, &mut neg_rx).await;
        });

        camera.open_stream()?;

        Ok(App {
            _camera: camera,
            peer_connection,
            factory,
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
        })
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn logic(&mut self, _ctx: &egui::Context, frame: &mut eframe::Frame) {
        let res = self.camera_res;

        let peer_next_frame = self
            .peer_latest_frame
            .lock()
            .expect("Should be able to acquire lock.")
            .take();
        if let Some(frame_data) = peer_next_frame {
            frame
                .wgpu_render_state()
                .expect("Using wgpu to render, so should be able to acquire render_state.")
                .queue
                .write_texture(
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

        let client_next_frame = self
            .client_latest_frame
            .lock()
            .expect("Should be able to acquire lock.")
            .take();
        if let Some(frame_data) = client_next_frame {
            frame
                .wgpu_render_state()
                .expect("Using wgpu to render, so should be able to acquire render_state.")
                .queue
                .write_texture(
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
                UIEvent::StopCall => {
                    println!("Call disconnected! Stopping...");
                    std::process::exit(0);
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let rect = ui.max_rect();
        let (peer_center, peer_outline) = match self.peer_shape {
            AppShape::Circle => geometry::circle(rect.shrink(MARGIN)),
            AppShape::Star => geometry::star(rect.shrink(MARGIN)),
            AppShape::Rect => geometry::rectangle(rect.shrink(MARGIN)),
            AppShape::Heart => geometry::heart(rect.shrink(MARGIN)),
        };

        let (client_center, client_outline) = match self.shape {
            AppShape::Circle => geometry::circle(rect.shrink(MARGIN) / 2.0),
            AppShape::Star => geometry::star(rect.shrink(MARGIN) / 2.0),
            AppShape::Rect => geometry::rectangle(rect.shrink(MARGIN) / 2.0),
            AppShape::Heart => geometry::heart(rect.shrink(MARGIN) / 2.0),
        };

        let tex_size = vec2(
            self.camera_res.width() as f32,
            self.camera_res.height() as f32,
        );

        ui.painter().add(geometry::textured(
            peer_center,
            &peer_outline,
            self.peer_texture_id,
            tex_size,
        ));
        ui.painter().add(Shape::closed_line(
            peer_outline.clone(),
            Stroke::new(MARGIN, self.peer_color.to_color()),
        ));

        ui.painter().add(geometry::textured(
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
            if origin.is_some_and(|p| geometry::contains(&peer_outline, p)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }

        let button_pos = peer_center + vec2(0.0, -150.0);
        let button = Rect::from_center_size(button_pos, vec2(90.0, 32.0));
        let close = ui.put(button, egui::Button::new("Close")).clicked();

        if close || ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
            // If sends can't go through data channel, call is probably already stopping
            let _ = self.ui_data_channel.send(
                &serde_json::to_vec(&UIEvent::StopCall).expect("Should be trivial to parse."),
                false,
            );

            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }

        if ui.ctx().input(|i| i.key_pressed(Key::Space)) {
            self.shape = match self.shape {
                AppShape::Circle => AppShape::Star,
                AppShape::Star => AppShape::Rect,
                AppShape::Rect => AppShape::Heart,
                AppShape::Heart => AppShape::Circle,
            };

            let shape_event_data = serde_json::to_vec(&UIEvent::ShapeChange(self.shape))
                .expect("Should be serializable.");

            if let Err(e) = self.ui_data_channel.send(&shape_event_data, false) {
                eprintln!("Couldn't send UI data to peer.");
                eprintln!("{e}");
            }
        }

        if ui.ctx().input(|i| i.key_pressed(Key::Comma)) {
            self.color = match self.color {
                AppColor::Pink => AppColor::Yellow,
                AppColor::Yellow => AppColor::Purple,
                AppColor::Purple => AppColor::Pink,
            };
            let color_event_data = serde_json::to_vec(&UIEvent::ColorChange(self.color))
                .expect("Should be serializable.");

            if let Err(e) = self.ui_data_channel.send(&color_event_data, false) {
                eprintln!("Couldn't send UI data to peer.");
                eprintln!("{e}");
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.peer_connection.close();
        self.factory.release_platform_adm();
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

    yuyv422_to_yuv420(&mut planar_dst, img).expect("Passed buffer should be valid data.");
    i420_buf
}
