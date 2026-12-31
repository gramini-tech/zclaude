//! The editor extension as a VSIX: a zip with two files that describe it beside `extension/`'s own.
//! Every entry has the same date, so equal files give an equal package.

use std::path::Path;
use std::{fs, io};

use serde_json::Value;

const TYPES: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension=".js" ContentType="application/javascript"/><Default Extension=".json" ContentType="application/json"/><Default Extension=".md" ContentType="text/markdown"/><Default Extension=".png" ContentType="image/png"/><Default Extension=".svg" ContentType="image/svg+xml"/><Default Extension=".txt" ContentType="text/plain"/><Default Extension=".vsixmanifest" ContentType="text/xml"/></Types>
"#;

/// The package of the extension in `from`.
pub fn pack(from: &Path) -> io::Result<Vec<u8>> {
    let manifest = fs::read(from.join("package.json"))?;
    let mut zip = Zip::default();
    zip.add(
        "extension.vsixmanifest",
        describe(&serde_json::from_slice(&manifest)?)?.as_bytes(),
    )?;
    zip.add("[Content_Types].xml", TYPES.as_bytes())?;
    zip.add("extension/package.json", &manifest)?;
    for (name, file) in [
        ("icon.png", "icon.png"),
        ("deck.svg", "deck.svg"),
        ("readme.md", "README.md"),
        ("LICENSE.txt", "LICENSE"),
    ] {
        zip.add(&format!("extension/{name}"), &fs::read(from.join(file))?)?;
    }
    let mut sources = fs::read_dir(from.join("src"))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    sources.sort();
    for path in sources
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "js"))
    {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        zip.add(&format!("extension/src/{name}"), &fs::read(path)?)?;
    }
    zip.finish()
}

/// The manifest that the editor reads before it unpacks the rest.
fn describe(package: &Value) -> io::Result<String> {
    let text = |at: &str| {
        package
            .pointer(at)
            .and_then(Value::as_str)
            .map(xml)
            .ok_or_else(|| io::Error::other(format!("extension/package.json has no {at}")))
    };
    let list = |at: &str| {
        let words = package.pointer(at).and_then(Value::as_array);
        let words: Vec<_> = words
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        xml(&words.join(","))
    };
    Ok(format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id="{id}" Version="{version}" Publisher="{publisher}" />
    <DisplayName>{label}</DisplayName>
    <Description xml:space="preserve">{about}</Description>
    <Tags>{tags}</Tags>
    <Categories>{categories}</Categories>
    <GalleryFlags>Public</GalleryFlags>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="{engine}" />
      <Property Id="Microsoft.VisualStudio.Code.ExtensionKind" Value="workspace" />
      <Property Id="Microsoft.VisualStudio.Code.ExecutesCode" Value="true" />
    </Properties>
    <License>extension/LICENSE.txt</License>
    <Icon>extension/icon.png</Icon>
  </Metadata>
  <Installation>
    <InstallationTarget Id="Microsoft.VisualStudio.Code" />
  </Installation>
  <Dependencies />
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true" />
    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/readme.md" Addressable="true" />
    <Asset Type="Microsoft.VisualStudio.Services.Content.License" Path="extension/LICENSE.txt" Addressable="true" />
    <Asset Type="Microsoft.VisualStudio.Services.Icons.Default" Path="extension/icon.png" Addressable="true" />
  </Assets>
</PackageManifest>
"#,
        id = text("/name")?,
        version = text("/version")?,
        publisher = text("/publisher")?,
        label = text("/displayName")?,
        about = text("/description")?,
        engine = text("/engines/vscode")?,
        tags = list("/keywords"),
        categories = list("/categories"),
    ))
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A zip of deflated files, written front to back.
#[derive(Default)]
struct Zip {
    body: Vec<u8>,
    directory: Vec<u8>,
    count: u16,
}

impl Zip {
    fn add(&mut self, name: &str, content: &[u8]) -> io::Result<()> {
        let packed = miniz_oxide::deflate::compress_to_vec(content, 9);
        let at = number(self.body.len())?;
        // What the two headers of an entry share: version 2.0, names in UTF-8, deflate, 1 January 1980.
        let mut about = Vec::new();
        for half in [20_u16, 0x0800, 8, 0, 0x0021] {
            about.extend(half.to_le_bytes());
        }
        for word in [crc(content), number(packed.len())?, number(content.len())?] {
            about.extend(word.to_le_bytes());
        }
        let length = u16::try_from(name.len()).map_err(io::Error::other)?;
        about.extend(length.to_le_bytes());
        about.extend([0; 2]);

        self.body.extend(b"PK\x03\x04");
        self.body.extend(&about);
        self.body.extend(name.as_bytes());
        self.body.extend(packed);

        self.directory.extend(b"PK\x01\x02");
        self.directory.extend(20_u16.to_le_bytes());
        self.directory.extend(&about);
        // No comment, first disk, no attributes.
        self.directory.extend([0; 10]);
        self.directory.extend(at.to_le_bytes());
        self.directory.extend(name.as_bytes());
        self.count += 1;
        Ok(())
    }

    fn finish(mut self) -> io::Result<Vec<u8>> {
        let (at, size) = (number(self.body.len())?, number(self.directory.len())?);
        self.body.append(&mut self.directory);
        self.body.extend(b"PK\x05\x06\0\0\0\0");
        self.body.extend(self.count.to_le_bytes());
        self.body.extend(self.count.to_le_bytes());
        self.body.extend(size.to_le_bytes());
        self.body.extend(at.to_le_bytes());
        self.body.extend([0; 2]);
        Ok(self.body)
    }
}

fn number(size: usize) -> io::Result<u32> {
    u32::try_from(size).map_err(io::Error::other)
}

fn crc(content: &[u8]) -> u32 {
    !content.iter().fold(!0, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            (sum >> 1) ^ (0xEDB8_8320 * (sum & 1))
        })
    })
}
