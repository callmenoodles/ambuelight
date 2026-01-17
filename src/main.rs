use scap::{
    capturer::{Capturer, Resolution, Options},
    frame::{Frame, FrameType, VideoFrame},
};
use std::process;
use std::time::Duration;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use log::{info, error, warn};
use mqtt::{Client, ConnectOptions, CreateOptions, CreateOptionsBuilder, ConnectOptionsBuilder, Message};
use dotenv::dotenv;
use std::env;

extern crate paho_mqtt as mqtt;

const FPS: u32 = 10;
const ACCURACY: f32 = 0.125;
const TRANSITION_TIME: f32 = 0.25;

fn main() {
    assert!(FPS > 0);
    assert!(ACCURACY > 0.0 && ACCURACY <= 1.0);
    assert_eq!((1.0/ACCURACY) as i32 % 2, 0);  // https://en.wikipedia.org/wiki/Dyadic_rational

    if !scap::is_supported() {
        error!("Platform not supported.");
        return;
    }

    if !scap::has_permission() {
        warn!("No permission to capture screen.");
        info!("Requesting permission to capture screen...");

        if !scap::request_permission() {
            error!("Permission to capture screen denied.");
            return;
        }
    }

    let options = Options {
        fps: FPS,
        show_cursor: false,
        show_highlight: false,
        excluded_targets: None,
        output_type: FrameType::BGRAFrame,
        output_resolution: Resolution::_480p,
        captures_audio: false,
        ..Default::default()
    };

    let mut recorder: Capturer = Capturer::build(options).unwrap_or_else(|err| {
        error!("Failed to build Capturer: {err}");
        process::exit(1);
    });

    recorder.start_capture();

    dotenv().ok();
    let server_uri: String = env::var("MQTT_SERVER_URI").unwrap();

    let opts: CreateOptions = CreateOptionsBuilder::new()
        .server_uri(server_uri)
        .finalize();

    let client: Client = Client::new(opts).unwrap_or_else(|err| {
        error!("Failed to create MQTT client: {err}");
        process::exit(1);
    });

    let conn_opts: ConnectOptions = ConnectOptionsBuilder::new()
        .keep_alive_interval(Duration::from_secs(20))
        .clean_session(true)
        .finalize();

    if let Err(e) = client.connect(conn_opts) {
        error!("Failed to connect to MQTT server: {e}");
        process::exit(1);
    }

    // Allow for multiple owners of the client and recorder to gracefully exit the application
    let is_running: Arc<AtomicBool> = Arc::new(AtomicBool::new(true));
    let is_running_ptr: Arc<AtomicBool> = is_running.clone();

    ctrlc::set_handler(move || {
        info!("Received Ctrl+C, closing MQTT connection...");
        is_running_ptr.store(false, Ordering::SeqCst);  // Sequence in predictable order
    }).expect("Error setting Ctrl-C handler");

    while is_running.load(Ordering::SeqCst) {
        let frame_res= recorder.get_next_frame();
        
        let frame: VideoFrame = match frame_res {
            Ok(Frame::Video(frame)) => frame,
            Ok(Frame::Audio(_)) => continue,
            Err(e) => {
                error!("Failed to get next frame: {e}");
                break;
            }
        };

        match frame {
            VideoFrame::BGRx(frame) => {
                let mut b_sum: i32 = 0;
                let mut g_sum: i32 = 0;
                let mut r_sum: i32 = 0;

                for chunk in frame.data
                    .chunks_exact(4)
                    .step_by((1.0/ACCURACY) as usize) {

                    b_sum += chunk[0] as i32;
                    g_sum += chunk[1] as i32;
                    r_sum += chunk[2] as i32;
                }

                let total_pixels: i32 = frame.width * frame.height / (1.0 / ACCURACY) as i32;
                // let total_pixels: i32 = frame.width * frame.height;
                let r_mean: i32 = r_sum / total_pixels;
                let g_mean: i32 = g_sum / total_pixels;
                let b_mean: i32 = b_sum / total_pixels;

                let message: Message = Message::new(
                    "zigbee2mqtt/desk_light/set",
                    format!(
                        "{{\"color\":{{\"rgb\":\"{},{},{}\"}}, \"transition\":{TRANSITION_TIME}}}",
                        r_mean, g_mean, b_mean
                    ), 0);
                let tok = client.publish(message);

                if let Err(e) = tok {
                    println!("Error sending message: {:?}", e);
                }
            }
            _ => {}
        }
    }

    recorder.stop_capture();

    info!("Closing MQTT connection...");
    let tok = client.disconnect(None);

    if let Err(e) = tok {
        warn!("Failed to disconnect from MQTT server: {e}");
    }
}