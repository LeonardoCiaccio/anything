//! File type classification by extension.
//!
//! Two independent questions are answered here:
//!
//! * [`ContentKind`]: *can we extract text from this file, and how?*
//! * [`Category`]: *what broad kind of file is this?* (used by the `type:`
//!   filter and for icons).

use serde::{Deserialize, Serialize};

/// How the textual content of a file is extracted.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ContentKind {
    /// Plain text in any encoding (also source code, CSV, JSON, …).
    Text = 1,
    /// HTML / XHTML: tags are stripped.
    Html = 2,
    Pdf = 3,
    /// Word (OOXML): docx, docm, dotx, dotm.
    Docx = 4,
    /// Excel (OOXML): xlsx, xlsm, xltx, xltm, xlsb.
    Xlsx = 5,
    /// PowerPoint (OOXML): pptx, pptm, ppsx, potx, …
    Pptx = 6,
    /// Legacy Word binary.
    Doc = 7,
    /// Legacy Excel binary.
    Xls = 8,
    /// Legacy PowerPoint binary.
    Ppt = 9,
    /// OpenDocument text / spreadsheet / presentation.
    Odf = 10,
    Epub = 11,
    Rtf = 12,
    /// A picture. It has no text of its own: what is written in it is read
    /// by text recognition (see [`crate::ocr`]).
    Image = 13,
}

impl ContentKind {
    pub fn from_u8(v: u8) -> Option<ContentKind> {
        Some(match v {
            1 => ContentKind::Text,
            2 => ContentKind::Html,
            3 => ContentKind::Pdf,
            4 => ContentKind::Docx,
            5 => ContentKind::Xlsx,
            6 => ContentKind::Pptx,
            7 => ContentKind::Doc,
            8 => ContentKind::Xls,
            9 => ContentKind::Ppt,
            10 => ContentKind::Odf,
            11 => ContentKind::Epub,
            12 => ContentKind::Rtf,
            13 => ContentKind::Image,
            _ => return None,
        })
    }

    /// Plain text is cheap and safe to decode in-process. Everything else is
    /// parsed by a format library and is run in an isolated worker process
    /// when one is available.
    pub fn needs_isolation(self) -> bool {
        !matches!(self, ContentKind::Text | ContentKind::Html)
    }

    pub fn label(self) -> &'static str {
        match self {
            ContentKind::Text => "text",
            ContentKind::Html => "html",
            ContentKind::Pdf => "pdf",
            ContentKind::Docx => "docx",
            ContentKind::Xlsx => "xlsx",
            ContentKind::Pptx => "pptx",
            ContentKind::Doc => "doc",
            ContentKind::Xls => "xls",
            ContentKind::Ppt => "ppt",
            ContentKind::Odf => "odf",
            ContentKind::Epub => "epub",
            ContentKind::Rtf => "rtf",
            ContentKind::Image => "image",
        }
    }
}

/// Broad file category.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Category {
    Other = 0,
    Folder = 1,
    Document = 2,
    Pdf = 3,
    Spreadsheet = 4,
    Presentation = 5,
    Text = 6,
    Code = 7,
    Image = 8,
    Audio = 9,
    Video = 10,
    Archive = 11,
    Executable = 12,
    Ebook = 13,
}

impl Category {
    pub const ALL: [Category; 14] = [
        Category::Other,
        Category::Folder,
        Category::Document,
        Category::Pdf,
        Category::Spreadsheet,
        Category::Presentation,
        Category::Text,
        Category::Code,
        Category::Image,
        Category::Audio,
        Category::Video,
        Category::Archive,
        Category::Executable,
        Category::Ebook,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Other => "File",
            Category::Folder => "Folder",
            Category::Document => "Document",
            Category::Pdf => "PDF",
            Category::Spreadsheet => "Spreadsheet",
            Category::Presentation => "Presentation",
            Category::Text => "Text",
            Category::Code => "Code",
            Category::Image => "Image",
            Category::Audio => "Audio",
            Category::Video => "Video",
            Category::Archive => "Archive",
            Category::Executable => "Executable",
            Category::Ebook => "E-book",
        }
    }

    /// Parse the argument of a `type:` filter.
    pub fn parse(s: &str) -> Option<Vec<Category>> {
        let one = |c| Some(vec![c]);
        match s.to_ascii_lowercase().as_str() {
            "folder" | "folders" | "dir" | "directory" => one(Category::Folder),
            "doc" | "docs" | "document" | "documents" | "word" => Some(vec![
                Category::Document,
                Category::Pdf,
                Category::Spreadsheet,
                Category::Presentation,
                Category::Ebook,
            ]),
            "pdf" => one(Category::Pdf),
            "sheet" | "sheets" | "spreadsheet" | "spreadsheets" | "excel" => {
                one(Category::Spreadsheet)
            }
            "slides" | "presentation" | "presentations" | "powerpoint" => {
                one(Category::Presentation)
            }
            "text" | "txt" => one(Category::Text),
            "code" | "source" => one(Category::Code),
            "image" | "images" | "picture" | "pictures" | "pic" | "photo" | "photos" => {
                one(Category::Image)
            }
            "audio" | "music" | "sound" => one(Category::Audio),
            "video" | "videos" | "movie" | "movies" => one(Category::Video),
            "archive" | "archives" | "zip" | "compressed" => one(Category::Archive),
            "exe" | "executable" | "executables" | "app" | "program" => one(Category::Executable),
            "ebook" | "ebooks" | "book" | "books" => one(Category::Ebook),
            "file" | "files" => Some(
                Category::ALL
                    .iter()
                    .copied()
                    .filter(|c| *c != Category::Folder)
                    .collect(),
            ),
            _ => None,
        }
    }
}

/// Extension of a file name, without the dot, as written.
/// `.bashrc` and `Makefile` have no extension; `a.tar.gz` has `gz`.
pub fn extension_of(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 == name.len() {
        return None;
    }
    let ext = &name[dot + 1..];
    if ext.len() > 24 || ext.bytes().any(|b| b == b' ' || b == b'/' || b == b'\\') {
        return None;
    }
    Some(ext)
}

const TEXT_EXTS: &[&str] = &[
    "txt",
    "text",
    "md",
    "markdown",
    "mdown",
    "mkd",
    "rst",
    "log",
    "csv",
    "tsv",
    "tab",
    "json",
    "jsonl",
    "ndjson",
    "json5",
    "geojson",
    "xml",
    "xsd",
    "xsl",
    "xslt",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "config",
    "properties",
    "tex",
    "latex",
    "bib",
    "sty",
    "srt",
    "vtt",
    "sub",
    "ass",
    "nfo",
    "org",
    "adoc",
    "asciidoc",
    "textile",
    "wiki",
    "eml",
    "ics",
    "vcf",
    "ldif",
    "plist",
    "reg",
    "inf",
    "desktop",
    "service",
    "list",
    "lst",
    "readme",
    "me",
    "1st",
    "diz",
    "svg",
    "rdf",
    "opml",
    "rss",
    "atom",
    "kml",
    "gpx",
    "po",
    "strings",
    "resx",
    "man",
    "ipynb",
    "editorconfig",
    "gitignore",
    "gitattributes",
    "dockerignore",
    "env",
    "lock",
    "sum",
    "mod",
    "diff",
    "patch",
    "rej",
];

const CODE_EXTS: &[&str] = &[
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "hh",
    "hxx",
    "inl",
    "ino",
    "cs",
    "csx",
    "java",
    "kt",
    "kts",
    "groovy",
    "gradle",
    "scala",
    "sc",
    "py",
    "pyw",
    "pyi",
    "pyx",
    "rb",
    "erb",
    "rake",
    "gemspec",
    "rs",
    "go",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "tsx",
    "mts",
    "cts",
    "php",
    "phtml",
    "pl",
    "pm",
    "t",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ksh",
    "csh",
    "ps1",
    "psm1",
    "psd1",
    "bat",
    "cmd",
    "swift",
    "m",
    "mm",
    "lua",
    "r",
    "rmd",
    "jl",
    "hs",
    "lhs",
    "ml",
    "mli",
    "fs",
    "fsx",
    "fsi",
    "ex",
    "exs",
    "erl",
    "hrl",
    "clj",
    "cljs",
    "cljc",
    "edn",
    "dart",
    "vue",
    "svelte",
    "astro",
    "css",
    "scss",
    "sass",
    "less",
    "styl",
    "sql",
    "psql",
    "tf",
    "tfvars",
    "hcl",
    "proto",
    "thrift",
    "graphql",
    "gql",
    "asm",
    "s",
    "f",
    "f90",
    "f95",
    "for",
    "vb",
    "vbs",
    "bas",
    "cls",
    "pas",
    "pp",
    "d",
    "nim",
    "zig",
    "v",
    "sv",
    "svh",
    "vhd",
    "vhdl",
    "tcl",
    "awk",
    "sed",
    "el",
    "lisp",
    "lsp",
    "scm",
    "ss",
    "rkt",
    "cmake",
    "mk",
    "mak",
    "make",
    "ninja",
    "bzl",
    "bazel",
    "dockerfile",
    "nix",
    "sol",
    "cob",
    "cbl",
    "ada",
    "adb",
    "ads",
    "pro",
    "prolog",
    "applescript",
    "ahk",
    "au3",
    "nsi",
    "iss",
    "wxs",
    "xaml",
    "razor",
    "cshtml",
    "vbhtml",
    "jsp",
    "asp",
    "aspx",
    "ejs",
    "hbs",
    "mustache",
    "twig",
    "jinja",
    "j2",
    "liquid",
    "njk",
    "pug",
    "jade",
    "haml",
    "slim",
    "coffee",
    "ls",
    "elm",
    "purs",
    "re",
    "rei",
    "res",
    "cr",
    "gd",
    "gdshader",
    "glsl",
    "vert",
    "frag",
    "hlsl",
    "wgsl",
    "shader",
    "cu",
    "cuh",
    "metal",
    "y",
    "l",
    "yy",
    "ll",
    "g4",
    "ebnf",
    "qml",
    "ui",
    "qrc",
    "pri",
    "csproj",
    "vbproj",
    "fsproj",
    "vcxproj",
    "sln",
    "props",
    "targets",
    "pom",
    "sbt",
    "cabal",
    "podspec",
    "gyp",
    "gypi",
    "bats",
    "vim",
    "tmux",
    "ipp",
    "tpp",
    "tcc",
    "def",
    "idl",
    "odl",
    "rc",
    "rc2",
    "manifest",
];

const HTML_EXTS: &[&str] = &["html", "htm", "xhtml", "xht", "shtml", "mht", "mhtml"];

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif", "avif",
    "ico", "icns", "psd", "psb", "ai", "eps", "raw", "cr2", "cr3", "nef", "arw", "dng", "orf",
    "rw2", "raf", "xcf", "kra", "tga", "pcx", "ppm", "pgm", "pbm", "jxl", "jp2", "exr", "hdr",
    "cur", "dds", "sketch", "fig", "emf", "wmf",
];

const AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "flac", "aac", "m4a", "ogg", "oga", "opus", "wma", "aiff", "aif", "ape", "alac",
    "mid", "midi", "amr", "mka", "ac3", "dts", "wv", "m4b", "ra", "au",
];

const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "flv", "webm", "mpg", "mpeg", "m2ts", "3gp", "3g2",
    "ogv", "vob", "rm", "rmvb", "asf", "divx", "f4v", "mxf",
];

const ARCHIVE_EXTS: &[&str] = &[
    "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "tbz", "tbz2", "xz", "txz", "zst", "lz", "lz4",
    "lzma", "cab", "iso", "img", "dmg", "jar", "war", "ear", "apk", "aab", "ipa", "deb", "rpm",
    "pkg", "msi", "msix", "appx", "snap", "flatpak", "appimage", "cpio", "ar", "z", "arj", "lzh",
    "ace", "vhdx", "wim", "squashfs", "whl", "egg", "crate", "nupkg", "gem",
];

const EXECUTABLE_EXTS: &[&str] = &[
    "exe", "dll", "so", "dylib", "sys", "com", "scr", "bin", "elf", "o", "obj", "a", "lib",
    "class", "pyc", "pyo", "wasm", "ko", "efi", "drv", "ocx", "cpl", "lnk", "app", "run", "out",
];

/// How to extract text from a file with the given (lower-case) extension.
pub fn content_kind_for_ext(ext: &str) -> Option<ContentKind> {
    Some(match ext {
        "pdf" => ContentKind::Pdf,
        "docx" | "docm" | "dotx" | "dotm" => ContentKind::Docx,
        "xlsx" | "xlsm" | "xltx" | "xltm" | "xlsb" | "xlam" => ContentKind::Xlsx,
        "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" => ContentKind::Pptx,
        "doc" | "dot" => ContentKind::Doc,
        "xls" | "xlt" | "xla" => ContentKind::Xls,
        "ppt" | "pot" | "pps" => ContentKind::Ppt,
        "odt" | "ods" | "odp" | "ott" | "ots" | "otp" | "odg" | "fodt" | "fods" | "fodp" => {
            ContentKind::Odf
        }
        "epub" => ContentKind::Epub,
        "rtf" => ContentKind::Rtf,
        _ if HTML_EXTS.contains(&ext) => ContentKind::Html,
        _ if TEXT_EXTS.contains(&ext) || CODE_EXTS.contains(&ext) => ContentKind::Text,
        _ => return None,
    })
}

/// Picture formats whose text can be recognised (lower-case extensions).
pub const OCR_IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "bmp", "tif", "tiff", "gif", "webp",
];

/// Is `name` a picture that text recognition can read?
pub fn is_ocr_image_name(name: &str) -> bool {
    extension_of(name).is_some_and(|ext| {
        ext.len() <= 16 && {
            let mut buf = [0u8; 16];
            OCR_IMAGE_EXTS.contains(&lower_ascii(ext, &mut buf))
        }
    })
}

/// Well-known extension-less text files.
pub fn is_known_text_name(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "readme",
        "license",
        "licence",
        "copying",
        "authors",
        "contributors",
        "changelog",
        "changes",
        "news",
        "todo",
        "notice",
        "install",
        "makefile",
        "gnumakefile",
        "dockerfile",
        "containerfile",
        "vagrantfile",
        "rakefile",
        "gemfile",
        "procfile",
        "brewfile",
        "justfile",
        "cmakelists.txt",
        "jenkinsfile",
        "codeowners",
        "version",
        "history",
        "thanks",
        "maintainers",
        "patents",
        "security",
    ];
    if name.len() > 20 {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    NAMES.contains(&lower.as_str())
}

/// Content kind for a file name, considering both its extension and
/// well-known extension-less names.
pub fn content_kind_for_name(name: &str) -> Option<ContentKind> {
    match extension_of(name) {
        Some(ext) => {
            if ext.len() > 16 {
                return None;
            }
            let mut buf = [0u8; 16];
            let lower = lower_ascii(ext, &mut buf);
            content_kind_for_ext(lower)
        }
        None => is_known_text_name(name).then_some(ContentKind::Text),
    }
}

fn lower_ascii<'a>(s: &str, buf: &'a mut [u8; 16]) -> &'a str {
    let n = s.len().min(16);
    buf[..n].copy_from_slice(&s.as_bytes()[..n]);
    buf[..n].make_ascii_lowercase();
    // Non-ASCII extensions are left as-is byte-wise, which keeps them valid UTF-8.
    std::str::from_utf8(&buf[..n]).unwrap_or("")
}

/// Broad category for a (lower-case) extension.
pub fn category_for_ext(ext: &str) -> Category {
    match ext {
        "pdf" | "xps" | "oxps" | "djvu" | "ps" => Category::Pdf,
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "odt" | "ott" | "fodt" | "rtf"
        | "wpd" | "wps" | "pages" | "abw" | "hwp" | "one" => Category::Document,
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" | "xla" | "xlam" | "ods"
        | "ots" | "fods" | "numbers" | "csv" | "tsv" => Category::Spreadsheet,
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "ppsm" | "pot" | "potx" | "potm" | "odp"
        | "otp" | "fodp" | "key" => Category::Presentation,
        "epub" | "mobi" | "azw" | "azw3" | "fb2" | "cbz" | "cbr" | "lit" => Category::Ebook,
        _ if HTML_EXTS.contains(&ext) => Category::Code,
        _ if CODE_EXTS.contains(&ext) => Category::Code,
        _ if TEXT_EXTS.contains(&ext) => Category::Text,
        _ if IMAGE_EXTS.contains(&ext) => Category::Image,
        _ if AUDIO_EXTS.contains(&ext) => Category::Audio,
        _ if VIDEO_EXTS.contains(&ext) => Category::Video,
        _ if ARCHIVE_EXTS.contains(&ext) => Category::Archive,
        _ if EXECUTABLE_EXTS.contains(&ext) => Category::Executable,
        _ => Category::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(extension_of("report.PDF"), Some("PDF"));
        assert_eq!(extension_of("a.tar.gz"), Some("gz"));
        assert_eq!(extension_of(".bashrc"), None);
        assert_eq!(extension_of("Makefile"), None);
        assert_eq!(extension_of("trailing."), None);
        assert_eq!(extension_of("v1.2 final"), None);
    }

    #[test]
    fn content_kinds() {
        assert_eq!(content_kind_for_name("Report.PDF"), Some(ContentKind::Pdf));
        assert_eq!(content_kind_for_name("a.DocX"), Some(ContentKind::Docx));
        assert_eq!(content_kind_for_name("deck.pptx"), Some(ContentKind::Pptx));
        assert_eq!(content_kind_for_name("old.xls"), Some(ContentKind::Xls));
        assert_eq!(content_kind_for_name("notes.md"), Some(ContentKind::Text));
        assert_eq!(content_kind_for_name("main.rs"), Some(ContentKind::Text));
        assert_eq!(content_kind_for_name("index.html"), Some(ContentKind::Html));
        assert_eq!(content_kind_for_name("README"), Some(ContentKind::Text));
        assert_eq!(content_kind_for_name("photo.jpg"), None);
        assert!(is_ocr_image_name("photo.JPG"));
        assert!(is_ocr_image_name("scan.tiff"));
        assert!(!is_ocr_image_name("drawing.svg"));
        assert!(!is_ocr_image_name("clip.heic"));
        assert!(!is_ocr_image_name("png"));
        assert_eq!(
            ContentKind::from_u8(ContentKind::Image as u8),
            Some(ContentKind::Image)
        );
        assert_eq!(content_kind_for_name("noext"), None);
    }

    #[test]
    fn categories() {
        assert_eq!(category_for_ext("pdf"), Category::Pdf);
        assert_eq!(category_for_ext("xlsx"), Category::Spreadsheet);
        assert_eq!(category_for_ext("rs"), Category::Code);
        assert_eq!(category_for_ext("mp3"), Category::Audio);
        assert_eq!(category_for_ext("weird"), Category::Other);
        assert!(Category::parse("docs").unwrap().contains(&Category::Pdf));
        assert_eq!(Category::parse("nope"), None);
    }

    #[test]
    fn no_duplicate_extension_classification() {
        // Each extension must resolve to exactly one content kind.
        for ext in TEXT_EXTS.iter().chain(CODE_EXTS) {
            assert_eq!(
                content_kind_for_ext(ext),
                Some(ContentKind::Text),
                "{ext} should be text"
            );
        }
    }
}
