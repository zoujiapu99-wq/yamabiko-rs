use tsubasa_core::simulation::run;
#[test]
fn fec_random_and_burst_loss_across_seeds() {
    for seed in [1, 42, 2026] {
        for preset in [2, 3, 8] { assert!(run(preset, seed, true).unwrap().passed); }
    }
}
#[test]
fn repeated_connection_lifecycle() {
    for seed in 0..16 { assert!(run(7, seed, true).unwrap().passed); }
}
