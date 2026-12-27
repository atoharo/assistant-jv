//! Text to a WAV file, with the finished voice:
//! `cargo run --release -p jv-speak --example say -- <voice folder> <out.wav> "Text to say."`
//!
//! With `--install` before the folder the voice is downloaded first.

use std::io::Write;
use std::time::Instant;
use veilrig_core::audio::Pcm;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let install = args.first().is_some_and(|a| a == "--install");
    if install {
        args.remove(0);
    }
    let [dir, out, text] = args.as_slice() else {
        anyhow::bail!("usage: say [--install] <voice folder> <out.wav> <text>");
    };
    let dir = std::path::PathBuf::from(dir);
    if install {
        jv_speak::install_pack(&dir, &|a, b| {
            print!("\r{} of {} MB", a >> 20, b >> 20);
            let _ = std::io::stdout().flush();
        })
        .await?;
        println!();
    }
    let t = Instant::now();
    let voice = tokio::task::spawn_blocking(move || jv_speak::Voice::load(&dir)).await??;
    println!("loaded in {:.2} s", t.elapsed().as_secs_f32());
    let (v, line) = (voice.clone(), text.clone());
    let t = Instant::now();
    let x = tokio::task::spawn_blocking(move || v.synthesize_in_room(&line)).await??;
    let (took, secs) = (t.elapsed().as_secs_f32(), x.len() as f32 / 24_000.0);
    println!(
        "{secs:.2} s of speech in {took:.2} s (real-time factor {:.2})",
        took / secs
    );
    let samples = x.iter().map(|s| (s * 32767.0) as i16).collect();
    std::fs::write(out, Pcm::new(24_000, samples).to_wav())?;
    Ok(())
}
