// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use weave_plugin::provision::Catalog;

fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let catalog = match args.next() {
        Some(flag) if flag == "--shipped" => {
            let path = args.next().ok_or("--shipped needs the shipped catalog path")?;
            Catalog::parse_shipped(&std::fs::read_to_string(path).map_err(|error| error.to_string())?)?
        }
        Some(path) => Catalog::parse(&std::fs::read_to_string(path).map_err(|error| error.to_string())?)?,
        None => Catalog::bundled(),
    };
    catalog.check()?;
    print!("{}", catalog.markdown());
    Ok(())
}
