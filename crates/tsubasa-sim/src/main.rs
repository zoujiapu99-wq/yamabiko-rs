use tsubasa_core::simulation::{run_json, PRESETS};
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let name = args.first().map(String::as_str).unwrap_or("clean");
    let Some(preset) = PRESETS.iter().position(|p| *p == name) else {
        eprintln!("scenario must be one of {}", PRESETS.join(", ")); std::process::exit(2);
    };
    let seed = match args.get(1).map(|s| s.parse::<u64>()).transpose() {
        Ok(seed) => seed.unwrap_or(42), Err(_) => { eprintln!("seed must be a u64"); std::process::exit(2); }
    };
    let json = run_json(preset, seed, !args.iter().any(|s| s == "--no-fec"));
    println!("{json}");
    if json.contains("\"passed\":false") { std::process::exit(1); }
}
