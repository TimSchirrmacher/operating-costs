//! Das fertige Programm: Start auf einer leeren Datenbank, Healthcheck, Stoppsignal

#[test]
fn starts_and_stops() {
    common::testing::program::check_server(env!("CARGO_BIN_EXE_operating-costs"), &[]);
}
