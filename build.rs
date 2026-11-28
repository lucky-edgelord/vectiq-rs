//! Embed assets/migrations/NNNN.sql, in order, as `MIGRATIONS`.
use std::{env, fs, path::Path};

fn main() {
    let dir = Path::new("assets/migrations");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<_> = fs::read_dir(dir)
        .expect("assets/migrations")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "sql"))
        .collect();
    files.sort();
    let mut out = String::from("/// The schema, oldest first. Index + 1 is the `user_version` it brings the database to.\npub const MIGRATIONS: &[&str] = &[\n");
    for (i, f) in files.iter().enumerate() {
        let want = format!("{:04}.sql", i + 1);
        assert_eq!(
            f.file_name().unwrap().to_str().unwrap(),
            want,
            "migrations must be numbered 0001.sql, 0002.sql, … with no gaps"
        );
        out += &format!("    include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{}\")),\n", f.display());
    }
    out += "];\n";
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("migrations.rs"), out).unwrap();
}
