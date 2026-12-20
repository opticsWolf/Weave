// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use weave_plugin::provision::Catalog;

fn main() -> Result<(), String> {
    let catalog = match std::env::args_os().nth(1) {
        Some(path) => Catalog::parse(&std::fs::read_to_string(path).map_err(|error| error.to_string())?)?,
        None => Catalog::bundled(),
    };
    catalog.check()?;
    print!("{}", catalog.markdown());
    Ok(())
}
