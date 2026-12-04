//! Whisper's speech models: English-only ones from whisper.cpp's own
//! collection, pinned and checked like Terminal Rooster's other downloads
//! (see [`crate::session::bundle`]).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::session::bundle::{self, Asset, Hash, Progress};

/// The commit of <https://huggingface.co/ggerganov/whisper.cpp> the models
/// are pinned to; their hashes are the ones it lists.
macro_rules! model_url {
    ($file:literal) => {
        concat!("https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/", $file)
    };
}

const TINY: Asset = Asset {
    url: model_url!("ggml-tiny.en.bin"),
    hash: Hash::Sha256("921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f"),
    size: 77_704_715,
};

const BASE: Asset = Asset {
    url: model_url!("ggml-base.en.bin"),
    hash: Hash::Sha256("a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002"),
    size: 147_964_211,
};

/// Quantized to 5 bits: a third of the full model's size.
const SMALL: Asset = Asset {
    url: model_url!("ggml-small.en-q5_1.bin"),
    hash: Hash::Sha256("bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30"),
    size: 190_098_681,
};

/// A speech model: bigger ones make fewer mistakes, and take longer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    Tiny,
    #[default]
    Base,
    Small,
}

impl Model {
    pub const ALL: [Model; 3] = [Model::Tiny, Model::Base, Model::Small];

    fn asset(self) -> &'static Asset {
        match self {
            Model::Tiny => &TINY,
            Model::Base => &BASE,
            Model::Small => &SMALL,
        }
    }

    /// Download size in bytes.
    pub fn download_size(self) -> u64 {
        self.asset().size
    }

    /// The language it hears.
    pub(super) fn language(self) -> &'static str {
        "en"
    }

    /// Where it is kept, downloaded or not.
    pub fn path(self) -> Option<PathBuf> {
        let file = self.asset().url.rsplit('/').next()?;
        bundle::local_data_subdir("whisper").map(|dir| dir.join(file))
    }

    /// Its file, if it was downloaded.
    pub fn installed(self) -> Option<PathBuf> {
        // Only a whole download, checked against its hash, gets this name.
        self.path().filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == self.download_size()))
    }

    /// Downloads it. Blocks for as long as the download takes, so run it on
    /// a thread of its own.
    pub fn install(self, progress: impl Fn(Progress)) -> crate::Result<PathBuf> {
        let path = self.path().ok_or(crate::Error::NoDataDir)?;
        bundle::fetch(self.asset(), &path, &progress)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_pinned_whole() {
        let mut files = std::collections::HashSet::new();
        for m in Model::ALL {
            let a = m.asset();
            assert!(a.hash.well_formed(), "{m:?}");
            assert!(a.url.starts_with("https://huggingface.co/ggerganov/whisper.cpp/resolve/"), "{m:?}");
            assert!(a.size > 10_000_000, "{m:?}");
            let file = m.path().unwrap();
            assert!(files.insert(file.clone()), "{m:?} has a file of its own");
            assert!(file.parent().unwrap().ends_with("whisper"));
        }
    }

    #[test]
    fn the_setting_is_stored_by_name() {
        assert_eq!(serde_json::to_string(&Model::Small).unwrap(), r#""small""#);
        assert_eq!(serde_json::from_str::<Model>(r#""tiny""#).unwrap(), Model::Tiny);
    }
}
