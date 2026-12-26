//! Measure the installed speech pack on audio files, through the same code the app uses.
//!
//! ```text
//! cargo run --release -p veilrig-voice --features local-stt --example speech_bench -- \
//!     <models dir> <cases.tsv> [name] [language]
//! ```
//!
//! Each line of the cases file is `path to a 16-bit WAV <tab> what was said <tab> group`. Prints
//! word error rate, speed (real-time factor: below 1 is faster than speech), and what the name gate
//! made of each clip. `-` as the reference means "this is not speech".

use std::collections::BTreeMap;
use std::time::Instant;
use veilrig_core::audio::{Pcm, Quick, is_noise};
use veilrig_core::config::VoiceConfig;
use veilrig_core::decide::{Called, NameGate};

fn words(t: &str) -> Vec<String> {
    t.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

fn errors(want: &[String], got: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=got.len()).collect();
    for (i, w) in want.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, g) in got.iter().enumerate() {
            let best = (diag + usize::from(w != g))
                .min(row[j + 1] + 1)
                .min(row[j] + 1);
            diag = row[j + 1];
            row[j + 1] = best;
        }
    }
    row[got.len()]
}

#[derive(Default)]
struct Sum {
    clips: usize,
    seconds: f64,
    full: f64,
    quick: f64,
    vad: f64,
    speech: usize,
    errors: usize,
    words: usize,
    called: usize,
    maybe: usize,
    noise: usize,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, cases, rest @ ..] = &args[..] else {
        return Err("usage: speech_bench <models dir> <cases.tsv> [name] [language]".into());
    };
    let name = rest.first().map_or("JV", String::as_str);
    let language = rest.get(1).map_or("auto", String::as_str);
    // Files that are already there are checked against their hashes; missing ones of a model that
    // has a folder are downloaded.
    let there: Vec<_> = veilrig_voice::pack::models_of(veilrig_voice::pack::Pack::Full)
        .into_iter()
        .filter(|m| std::path::Path::new(dir).join(&m.id).is_dir())
        .collect();
    veilrig_voice::pack::install_models(&there, dir.as_ref(), &|_, _| {}).await?;
    let stt = veilrig_voice::build_stt(&VoiceConfig::assistant(name, language, dir.into()))?;
    let gate = NameGate::new(&[name]);
    let t = Instant::now();
    stt.prepare().await?;
    println!(
        "loaded in {:.1} s; quick look: {:?}",
        t.elapsed().as_secs_f64(),
        stt.quick()
    );
    let mut groups: BTreeMap<String, Sum> = BTreeMap::new();
    for line in std::fs::read_to_string(cases)?.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let [path, said, group] = f[..] else { continue };
        let pcm = Pcm::from_wav(&std::fs::read(path)?)?.resample(16_000);
        let s = groups.entry(group.into()).or_default();
        s.clips += 1;
        s.seconds += pcm.samples.len() as f64 / 16_000.0;
        let t = Instant::now();
        let speech = stt.is_speech(&pcm).await;
        s.vad += t.elapsed().as_secs_f64();
        s.speech += usize::from(speech);
        let first = Pcm::new(
            16_000,
            pcm.samples[..pcm.samples.len().min(40_000)].to_vec(),
        );
        let mut quick = String::new();
        if stt.quick() == Quick::Separate {
            let t = Instant::now();
            quick = stt.transcribe_quick(&first).await?;
            s.quick += t.elapsed().as_secs_f64();
            s.maybe += usize::from(gate.maybe(&quick));
        }
        let t = Instant::now();
        let text = stt.transcribe(&pcm).await?;
        s.full += t.elapsed().as_secs_f64();
        s.noise += usize::from(is_noise(&text));
        s.called += usize::from(gate.judge(&text) != Called::No);
        if said != "-" {
            let want = words(said);
            s.errors += errors(&want, &words(&text));
            s.words += want.len();
        }
        println!(
            "[{group}] speech={speech} said={said:?}\n    quick={quick:?}\n    full={text:?} -> {:?}",
            gate.judge(&text)
        );
    }
    for (g, s) in groups {
        let n = s.clips as f64;
        println!(
            "== {g}: {} clips, {:.1} s each; WER {:.1}% ({}/{}); full {:.2} s per clip (RTF {:.2}); quick {:.2} s; vad {:.3} s; speech {}; quick name {}; called {}; noise text {}",
            s.clips,
            s.seconds / n,
            100.0 * s.errors as f64 / s.words.max(1) as f64,
            s.errors,
            s.words,
            s.full / n,
            s.full / s.seconds,
            s.quick / n,
            s.vad / n,
            s.speech,
            s.maybe,
            s.called,
            s.noise
        );
    }
    Ok(())
}
