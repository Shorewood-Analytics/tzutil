fn main() {
    match tzutil::get_system_timezone() {
        Ok(tz) => println!("{tz}"),
        Err(e) => {
            eprintln!("ERROR: {e}");
            std::process::exit(1);
        }
    }
}
