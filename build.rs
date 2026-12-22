use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use miniz_oxide::deflate::compress_to_vec_zlib;

const CITIES_TSV: &str = "ref/cities1000.txt";
const KEEP_FIELDS: [usize; 12] = [0, 1, 2, 7, 8, 10, 11, 4, 5, 14, 15, 17];

fn main() {
    println!("cargo:rerun-if-changed={CITIES_TSV}");

    let input = File::open(CITIES_TSV)
        .unwrap_or_else(|err| panic!("failed to open {CITIES_TSV}: {err}"));
    let mut compact = Vec::new();
    for line in BufReader::new(input).lines() {
        let line = line
            .unwrap_or_else(|err| panic!("failed to read {CITIES_TSV}: {err}"));
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 19 {
            continue;
        }
        for (position, field_index) in KEEP_FIELDS.iter().enumerate() {
            if position > 0 {
                compact.push(b'\t');
            }
            compact.extend_from_slice(fields[*field_index].as_bytes());
        }
        compact.push(b'\n');
    }

    let compressed = compress_to_vec_zlib(&compact, 9);
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR is not set");
    let out_path = Path::new(&out_dir).join("cities1000.tsv.zlib");
    let output = File::create(&out_path).unwrap_or_else(|err| {
        panic!("failed to create {}: {err}", out_path.display())
    });
    let mut writer = BufWriter::new(output);
    writer
        .write_all(&compressed)
        .expect("failed to write compressed cities1000 data");
    writer.flush().expect("failed to flush cities1000 data");
}
