//! Runs the stand-in for R2 on its own, for trying the app without a real bucket.

use fake_r2::{ACCESS_KEY, BUCKET, FakeR2, SECRET_KEY, faults::Faults};

const HELP: &str = "\
Usage: fake-r2 [--port 9000] [--speed <bytes per second>] [--faults <json file>] [--samples]

  --samples   Fills the bucket with example objects.
  --faults    A file like this one:
              {\"bytesPerSecond\": 200000, \"rules\": [
                {\"operation\": \"UploadPart\", \"skip\": 1, \"count\": 3,
                 \"fault\": {\"error\": {\"status\": 503, \"code\": \"SlowDown\"}}},
                {\"operation\": \"HeadObject\", \"fault\": \"wrongEtag\"}]}
              Faults: error, drop, loseAnswer, wrongEtag, wrongLength, delay {milliseconds}.

Change the faults while it runs:
  curl -X PUT --data-binary @faults.json http://127.0.0.1:9000/-/faults";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut port = 9000;
    let mut faults = Faults::default();
    let mut samples = false;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--port" => port = value()?.parse()?,
            "--speed" => faults.bytes_per_second = value()?.parse()?,
            "--faults" => faults = serde_json::from_slice(&std::fs::read(value()?)?)?,
            "--samples" => samples = true,
            _ => {
                println!("{HELP}");
                return Ok(());
            }
        }
    }
    let server = FakeR2::start(port).await?;
    server.set_faults(faults);
    if samples {
        fake_r2::samples::fill(&server);
    }
    println!("Endpoint:   {}", server.endpoint());
    println!("Bucket:     {BUCKET}");
    println!("Access key: {ACCESS_KEY}");
    println!("Secret key: {SECRET_KEY}");
    println!("Everything is in memory. Press Ctrl+C to stop.");
    std::future::pending::<()>().await;
    Ok(())
}
