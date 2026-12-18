//! What sort of thing a file is, from its extension, and which sort fills
//! each folder most.

use crate::tree::{Kind, NodeId, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Category {
    Video,
    Audio,
    Image,
    Document,
    Archive,
    DiskImage,
    Model,
    Code,
    Binary,
    Data,
    Other,
}

pub const ALL: [Category; 11] = [
    Category::Video,
    Category::Audio,
    Category::Image,
    Category::Document,
    Category::Archive,
    Category::DiskImage,
    Category::Model,
    Category::Code,
    Category::Binary,
    Category::Data,
    Category::Other,
];

impl Category {
    pub fn name(self) -> &'static str {
        match self {
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Image => "image",
            Category::Document => "document",
            Category::Archive => "archive",
            Category::DiskImage => "disk image",
            Category::Model => "AI model",
            Category::Code => "code",
            Category::Binary => "program",
            Category::Data => "data",
            Category::Other => "other",
        }
    }

    /// For queries: `kind:video`, `kind:model`, `kind:disk` …
    pub fn parse(s: &str) -> Option<Category> {
        Some(match s {
            "video" | "videos" | "movie" => Category::Video,
            "audio" | "music" | "sound" => Category::Audio,
            "image" | "images" | "photo" | "picture" => Category::Image,
            "doc" | "docs" | "document" | "text" => Category::Document,
            "archive" | "archives" | "zip" => Category::Archive,
            "disk" | "diskimage" | "iso" | "vm" => Category::DiskImage,
            "model" | "models" | "ai" => Category::Model,
            "code" | "source" => Category::Code,
            "binary" | "program" | "exe" | "lib" => Category::Binary,
            "data" | "db" | "log" => Category::Data,
            "other" => Category::Other,
            _ => return None,
        })
    }

    pub fn from_ext(ext: &str) -> Category {
        match ext {
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "mts" | "m2ts" | "wmv" | "flv" | "mpg" | "mpeg" | "3gp"
            | "braw" | "r3d" | "mxf" | "vob" => Category::Video,
            "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "aif" | "aiff" | "wma" | "alac" | "mid" | "midi"
            | "caf" | "w64" => Category::Audio,
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "tif" | "tiff" | "bmp" | "svg" | "raw" | "cr2"
            | "cr3" | "nef" | "arw" | "dng" | "orf" | "rw2" | "psd" | "xcf" | "kra" | "avif" | "ico" | "exr" => {
                Category::Image
            }
            "pdf" | "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp" | "txt" | "md" | "rtf"
            | "epub" | "tex" | "pages" | "numbers" | "key" | "mscz" => Category::Document,
            "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z" | "rar" | "lz4" | "deb" | "rpm" | "cab" | "jar"
            | "apk" | "aab" | "whl" | "crate" | "nupkg" | "flatpak" | "snap" => Category::Archive,
            "iso" | "img" | "qcow2" | "qcow" | "vdi" | "vmdk" | "vhd" | "vhdx" | "dmg" | "hdd" | "wim" | "esd" => {
                Category::DiskImage
            }
            "gguf" | "ggml" | "safetensors" | "onnx" | "pt" | "pth" | "ckpt" | "h5" | "tflite" | "mlmodel" | "pb"
            | "npz" => Category::Model,
            "rs" | "c" | "h" | "cc" | "cpp" | "hpp" | "py" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "go" | "java"
            | "kt" | "swift" | "rb" | "php" | "cs" | "lua" | "sh" | "html" | "css" | "scss" | "vue" | "dart"
            | "zig" | "toml" | "yaml" | "yml" | "ini" => Category::Code,
            "exe" | "msi" | "dll" | "so" | "dylib" | "a" | "o" | "obj" | "lib" | "rlib" | "rmeta" | "pdb" | "class"
            | "pyc" | "appimage" | "pkg" | "app" | "wasm" | "node" | "sys" => Category::Binary,
            "db" | "sqlite" | "sqlite3" | "json" | "csv" | "xml" | "parquet" | "log" | "dat" | "bin" | "pack"
            | "idx" | "mdb" | "ldb" | "arrow" | "npy" => Category::Data,
            _ => Category::Other,
        }
    }
}

/// The category of a file (folders and links count as Other).
pub fn of(tree: &Tree, id: NodeId) -> Category {
    if tree.node(id).kind != Kind::File {
        return Category::Other;
    }
    match tree.extension(id) {
        Some(e) => Category::from_ext(&e),
        None => Category::Other,
    }
}

/// For every node: the category holding most of its bytes, and what
/// share of the node that is (0..=255). Files are 100% their own kind.
pub fn dominant(tree: &Tree) -> Vec<(Category, u8)> {
    let n = tree.nodes.len();
    let mut out = vec![(Category::Other, 0u8); n];
    // A slot of per-category bytes for each directory only.
    let mut slot = vec![u32::MAX; n];
    let mut sums: Vec<[u64; ALL.len()]> = Vec::new();
    for (i, node) in tree.nodes.iter().enumerate() {
        if node.is_dir() {
            slot[i] = sums.len() as u32;
            sums.push([0; ALL.len()]);
        }
    }
    // Children always have larger ids than their parent: walk backwards.
    for id in (0..n as NodeId).rev() {
        let node = tree.node(id);
        let (cat, bytes) = if node.is_dir() {
            let s = &sums[slot[id as usize] as usize];
            let total: u64 = s.iter().sum();
            let (best, &b) = s.iter().enumerate().max_by_key(|&(_, b)| *b).unwrap();
            let share = (b as u128 * 255).checked_div(total as u128).unwrap_or(0) as u8;
            out[id as usize] = (ALL[best], share);
            (None, 0)
        } else {
            let c = of(tree, id);
            out[id as usize] = (c, 255);
            (Some(c), node.size())
        };
        if node.parent != crate::tree::NO_NODE {
            let ps = &mut sums[slot[node.parent as usize] as usize];
            match cat {
                Some(c) => ps[c as usize] += bytes,
                None => {
                    let mine = sums[slot[id as usize] as usize];
                    let ps = &mut sums[slot[node.parent as usize] as usize];
                    for (a, b) in ps.iter_mut().zip(mine) {
                        *a += b;
                    }
                }
            }
        }
    }
    out
}
