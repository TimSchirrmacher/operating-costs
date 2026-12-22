//! Bescheide lesen: Foto (JPEG, PNG, WebP) oder PDF. Eine PDF mit Text liefert ihren Text,
//! eine gescannte PDF ihre Bilder. Bilder gehen durch die Texterkennung (ocrs, Modelle in
//! modelle/). Ergebnis sind Zeilen wie auf dem Papier: Wörter mit gleicher Höhe zusammen, auch
//! über Tabellenspalten hinweg und bei schief fotografierten Seiten.

use std::{
    collections::HashSet,
    io::Cursor,
    sync::{LazyLock, OnceLock},
};

use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage, imageops::FilterType};
use lopdf::{Document, Object, ObjectId};
use ocrs::{ImageSource, OcrEngine, OcrEngineParams, TextItem};
use rten::Model;
use rten_imageproc::RotatedRect;
use tokio::sync::Semaphore;

use crate::table::{self, Cell, Table};

/// Größte Datei eines Bescheids
pub const FILE_LIMIT: usize = 25 * 1024 * 1024;
/// Längere Seiten werden für die Texterkennung verkleinert, das hält Zeit und Speicher klein.
/// Ein Scan mit 300 dpi und ein Foto mit 12 Megapixeln bleiben in voller Größe: verkleinert
/// liest die Erkennung kleine Ziffern schlechter.
const OCR_SIDE: u32 = 4200;
/// Vorschaubild auf der Seite des Bescheids
const PREVIEW_SIDE: u32 = 1600;
/// Die Texterkennung verliest je nach Bildgröße andere Ziffern. Geht das Gelesene nicht auf,
/// liest sie das Bild noch einmal kleiner und größer.
const SCALES: [f32; 3] = [1.0, 0.75, 1.5];
/// Höchstens so viele Seiten einer PDF
const MAX_PAGES: usize = 4;
/// Entpackte Bilddaten einer PDF höchstens
const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;

pub const UNSUPPORTED: &str = "Bitte eine PDF oder ein Foto als JPEG, PNG oder WebP hochladen. \
     Fotos vom iPhone im Format HEIC bitte als JPEG senden (Einstellungen › Kamera › Formate › \
     Maximale Kompatibilität).";

/// Gelesener Bescheid
#[derive(Debug, Default)]
pub struct Scan {
    /// Zeilen von oben nach unten
    pub rows: Vec<String>,
    /// Erste Seite als JPEG, falls es ein Bild gibt
    pub preview: Option<Vec<u8>>,
    /// Fälligkeiten mit den Beträgen je Abgabe
    pub table: Option<Table>,
    /// "pdf" für eine PDF mit Text, "ocr" für die Texterkennung
    pub source: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Jpeg,
    Png,
    Webp,
}

impl Kind {
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"%PDF") {
            Some(Self::Pdf)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"\x89PNG") {
            Some(Self::Png)
        } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        [Self::Pdf, Self::Jpeg, Self::Png, Self::Webp]
            .into_iter()
            .find(|kind| kind.extension() == extension)
    }
}

/// Eine Texterkennung zur Zeit: sie nutzt alle Kerne und braucht für eine Seite einige
/// hundert MB
static RUNNING: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(1));

/// Bewertet gelesene Zeilen: 0 heißt stimmig, sonst je größer, desto schlechter
pub type Judge = fn(&[String]) -> u64;

/// Meldet den Fortschritt: erledigte Schritte und wie viele es höchstens sind
pub type Progress = Box<dyn Fn(usize, usize) + Send>;

/// Liest einen Bescheid im Hintergrund
pub async fn read(bytes: Vec<u8>, judge: Judge, progress: Progress) -> Result<Scan, String> {
    let _permit = RUNNING
        .acquire()
        .await
        .map_err(|_| "Die Texterkennung ist beendet.".to_owned())?;
    tokio::task::spawn_blocking(move || scan(&bytes, judge, &progress))
        .await
        .map_err(|error| format!("Die Texterkennung ist abgebrochen: {error}"))?
}

pub fn scan(bytes: &[u8], judge: Judge, progress: &dyn Fn(usize, usize)) -> Result<Scan, String> {
    match Kind::detect(bytes) {
        Some(Kind::Pdf) => scan_pdf(bytes, judge, progress),
        Some(_) => {
            let image = decode(bytes)?;
            let preview = Some(preview(&image)?);
            let (rows, table) = recognize_best(std::slice::from_ref(&image), judge, progress)?;
            Ok(Scan {
                rows,
                preview,
                table,
                source: "ocr",
            })
        }
        None => Err(UNSUPPORTED.into()),
    }
}

/// Zeilen aller Bilder, in der Größe, in der sie am besten aufgehen. Eine Tabelle der
/// Fälligkeiten nutzt alle Durchläufe, bis ihre Summen aufgehen.
fn recognize_best(
    images: &[DynamicImage],
    judge: Judge,
    progress: &dyn Fn(usize, usize),
) -> Result<(Vec<String>, Option<Table>), String> {
    let mut best: Option<(u64, Vec<String>)> = None;
    let mut passes: Vec<Vec<Vec<Cell>>> = vec![Vec::new(); images.len()];
    let mut found = None;
    let steps = SCALES.len() * images.len();
    for (round, scale) in SCALES.into_iter().enumerate() {
        let mut rows = Vec::new();
        for (page, image) in images.iter().enumerate() {
            progress(round * images.len() + page, steps);
            let (lines, cells) = recognize(image, scale)?;
            rows.extend(lines);
            if !cells.is_empty() {
                passes[page].push(cells);
            }
        }
        let badness = judge(&rows);
        if best.as_ref().is_none_or(|(least, _)| badness < *least) {
            best = Some((badness, rows));
        }
        let tables: Vec<Table> = passes
            .iter()
            .filter_map(|pass| table::from_cells(pass))
            .collect();
        found = tables
            .iter()
            .find(|table| table.consistent)
            .or(tables.first())
            .cloned();
        let settled = found.as_ref().is_none_or(|table| table.consistent);
        if settled && best.as_ref().is_some_and(|(badness, _)| *badness == 0) {
            break;
        }
    }
    Ok((best.map(|(_, rows)| rows).unwrap_or_default(), found))
}

/// Bild mit der Ausrichtung laut EXIF, wie das Handy es anzeigt
fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    let error = |e: image::ImageError| format!("Das Bild lässt sich nicht lesen: {e}");
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("Das Bild lässt sich nicht lesen: {e}"))?
        .into_decoder()
        .map_err(error)?;
    let orientation = decoder.orientation().map_err(error)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(error)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn shrink(image: &DynamicImage, side: u32) -> DynamicImage {
    if image.width().max(image.height()) <= side {
        image.clone()
    } else {
        image.resize(side, side, FilterType::Triangle)
    }
}

fn preview(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let small = shrink(image, PREVIEW_SIDE).into_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&small)
        .map_err(|e| format!("Vorschaubild: {e}"))?;
    Ok(jpeg)
}

fn scan_pdf(bytes: &[u8], judge: Judge, progress: &dyn Fn(usize, usize)) -> Result<Scan, String> {
    let document =
        Document::load_mem(bytes).map_err(|e| format!("Die PDF lässt sich nicht lesen: {e}"))?;
    let pages: Vec<(u32, ObjectId)> = document.get_pages().into_iter().take(MAX_PAGES).collect();
    let numbers: Vec<u32> = pages.iter().map(|(number, _)| *number).collect();
    let text = document.extract_text(&numbers).unwrap_or_default();
    let mut images = Vec::new();
    for (_, page) in &pages {
        if let Some(image) = page_image(&document, *page) {
            images.push(image);
        }
    }
    let preview = images.first().map(preview).transpose()?;
    if text.chars().filter(|c| c.is_alphanumeric()).count() >= 40 {
        let rows: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        return Ok(Scan {
            table: table::from_text(&rows),
            rows,
            preview,
            source: "pdf",
        });
    }
    if images.is_empty() {
        return Err("Die PDF enthält weder Text noch ein lesbares Bild.".into());
    }
    let (rows, table) = recognize_best(&images, judge, progress)?;
    Ok(Scan {
        rows,
        table,
        preview,
        source: "ocr",
    })
}

/// Größtes lesbares Bild einer Seite: aus den Ressourcen der Seite, ihrer Formulare oder
/// Anmerkungen (manche Apps legen den Scan als Stempel ab)
fn page_image(document: &Document, page: ObjectId) -> Option<DynamicImage> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    collect_images(document, &Object::Reference(page), &mut seen, &mut found, 0);
    found
        .into_iter()
        .filter_map(|id| pdf_image(document, id))
        .filter(|image| image.width().min(image.height()) >= 300)
        .max_by_key(|image| u64::from(image.width()) * u64::from(image.height()))
}

fn collect_images(
    document: &Document,
    object: &Object,
    seen: &mut HashSet<ObjectId>,
    found: &mut Vec<ObjectId>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    let skip = |key: &[u8]| matches!(key, b"Parent" | b"SMask" | b"Mask" | b"P" | b"Dest");
    match object {
        Object::Reference(id) => {
            if !seen.insert(*id) {
                return;
            }
            let Ok(target) = document.get_object(*id) else {
                return;
            };
            if let Object::Stream(stream) = target
                && stream.dict.get(b"Subtype").and_then(Object::as_name).ok()
                    == Some(b"Image".as_slice())
            {
                found.push(*id);
                return;
            }
            collect_images(document, target, seen, found, depth + 1);
        }
        Object::Dictionary(dict) => {
            for (_, value) in dict.iter().filter(|(key, _)| !skip(key)) {
                collect_images(document, value, seen, found, depth + 1);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter().filter(|(key, _)| !skip(key)) {
                collect_images(document, value, seen, found, depth + 1);
            }
        }
        Object::Array(items) => {
            for item in items {
                collect_images(document, item, seen, found, depth + 1);
            }
        }
        _ => {}
    }
}

/// JPEG-Bilder (DCTDecode) und unkomprimierte oder Flate-komprimierte Graustufen- und
/// RGB-Bilder mit 8 Bit; andere (JBIG2, CCITT, CMYK) werden übergangen
fn pdf_image(document: &Document, id: ObjectId) -> Option<DynamicImage> {
    let stream = document.get_object(id).ok()?.as_stream().ok()?;
    let dict = &stream.dict;
    let filters: Vec<Vec<u8>> = stream
        .filters()
        .map(|list| list.into_iter().map(<[u8]>::to_vec).collect())
        .unwrap_or_default();
    if filters.last().is_some_and(|f| f == b"DCTDecode") {
        let jpeg = if filters.len() == 1 {
            stream.content.clone()
        } else {
            return None;
        };
        return decode(&jpeg).ok();
    }
    if filters.iter().any(|f| f != b"FlateDecode") {
        return None;
    }
    let width = u32::try_from(dict.get(b"Width").ok()?.as_i64().ok()?).ok()?;
    let height = u32::try_from(dict.get(b"Height").ok()?.as_i64().ok()?).ok()?;
    let bits = dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(8);
    if bits != 8 {
        return None;
    }
    let raw = if filters.is_empty() {
        stream.content.clone()
    } else {
        stream
            .decompressed_content_with_limit(MAX_IMAGE_BYTES)
            .ok()?
    };
    let pixels = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
    let colors = raw.len() / pixels.max(1);
    match colors {
        1 => image::GrayImage::from_raw(width, height, raw.get(..pixels)?.to_vec())
            .map(DynamicImage::ImageLuma8),
        3 => RgbImage::from_raw(width, height, raw.get(..pixels * 3)?.to_vec())
            .map(DynamicImage::ImageRgb8),
        _ => None,
    }
}

fn engine() -> Result<&'static OcrEngine, String> {
    static ENGINE: OnceLock<Result<OcrEngine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let detection =
                Model::load_static_slice(include_bytes!("../modelle/text-detection.onnx"))
                    .map_err(|e| format!("Modell der Texterkennung: {e}"))?;
            let recognition =
                Model::load_static_slice(include_bytes!("../modelle/text-recognition.onnx"))
                    .map_err(|e| format!("Modell der Texterkennung: {e}"))?;
            OcrEngine::new(OcrEngineParams {
                detection_model: Some(detection),
                recognition_model: Some(recognition),
                ..Default::default()
            })
            .map_err(|e| format!("Texterkennung: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Eine erkannte Zeile mit ihrer Lage auf der Seite
#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    /// Mitte
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Steigung der Grundlinie (dy/dx), bei einer schiefen Seite nicht 0
    pub slope: f32,
}

/// Zeilen eines Bilds, dazu seine Zellen, wenn es eine Tabelle mit Terminen enthält
fn recognize(image: &DynamicImage, scale: f32) -> Result<(Vec<String>, Vec<Cell>), String> {
    let engine = engine()?;
    // größer höchstens bis 5000 Pixel, sonst wird es langsam
    let side = (image.width().max(image.height()).min(OCR_SIDE) as f32 * scale).min(5000.0);
    let image = if scale == 1.0 {
        shrink(image, OCR_SIDE)
    } else {
        image.resize(side as u32, side as u32, FilterType::CatmullRom)
    }
    .into_rgb8();
    let error = |e: ocrs::OcrError| format!("Texterkennung: {e}");
    let source = ImageSource::from_bytes(image.as_raw(), image.dimensions())
        .map_err(|e| format!("Texterkennung: {e}"))?;
    let input = engine.prepare_input(source).map_err(error)?;
    let words = engine.detect_words(&input).map_err(error)?;
    let lines_of_words = engine.find_text_lines(&input, &words);
    let texts = engine
        .recognize_text(&input, &lines_of_words)
        .map_err(error)?;
    let lines: Vec<Line> = texts
        .iter()
        .flatten()
        .filter(|line| line.to_string().trim().chars().count() > 1)
        .map(|line| {
            let rect = line.rotated_rect();
            let center = rect.center();
            let up = rect.up_axis();
            Line {
                text: line.to_string().trim().to_owned(),
                x: center.x,
                y: center.y,
                width: rect.width(),
                height: rect.height(),
                slope: if up.y.abs() > f32::EPSILON {
                    up.x / -up.y
                } else {
                    0.0
                },
            }
        })
        .collect();
    let rows = rows(&lines);
    if !table::is_likely(&rows) {
        return Ok((rows, Vec::new()));
    }
    // Jede Spalte für sich lesen: über die Trennlinien hinweg verliest sich die Erkennung öfter
    let parts: Vec<_> = lines_of_words.iter().flat_map(|line| cells(line)).collect();
    let texts = engine.recognize_text(&input, &parts).map_err(error)?;
    let width = image.width() as f32;
    let cells = parts
        .iter()
        .zip(&texts)
        .filter_map(|(words, text)| {
            let (first, last) = (words.first()?, words.last()?);
            let left = first.center().x - first.width() / 2.0;
            let right = last.center().x + last.width() / 2.0;
            let count = words.len() as f32;
            Some(Cell {
                text: text.as_ref()?.to_string().trim().to_owned(),
                x: (left + right) / 2.0 / width,
                y: words.iter().map(|w| w.center().y).sum::<f32>() / count / width,
                height: words.iter().map(|w| w.height()).sum::<f32>() / count / width,
            })
        })
        .filter(|cell| !cell.text.is_empty())
        .collect();
    Ok((rows, cells))
}

/// Trennt eine Zeile an Lücken, die breiter als die Schrift hoch sind
fn cells(line: &[RotatedRect]) -> Vec<Vec<RotatedRect>> {
    let height = line.iter().map(RotatedRect::height).sum::<f32>() / line.len().max(1) as f32;
    let mut cells: Vec<Vec<RotatedRect>> = Vec::new();
    for word in line {
        let gap = cells.last().and_then(|cell| cell.last()).map(|last| {
            (word.center().x - word.width() / 2.0) - (last.center().x + last.width() / 2.0)
        });
        match (gap, cells.last_mut()) {
            (Some(gap), Some(cell)) if gap <= height => cell.push(*word),
            _ => cells.push(vec![*word]),
        }
    }
    cells
}

/// Ordnet erkannte Zeilenstücke zu Zeilen: Die Seite wird um ihre mittlere Neigung
/// gerade gerückt, dann gehören Stücke mit gleicher Höhe zusammen, von links nach rechts.
pub fn rows(lines: &[Line]) -> Vec<String> {
    if lines.is_empty() {
        return Vec::new();
    }
    let median = |mut values: Vec<f32>| -> f32 {
        if values.is_empty() {
            return 0.0;
        }
        values.sort_by(f32::total_cmp);
        values[values.len() / 2]
    };
    // Neigung aus langen Zeilen, sie ist dort am genauesten
    let slope = median(
        lines
            .iter()
            .filter(|l| l.width >= 8.0 * l.height)
            .map(|l| l.slope)
            .collect(),
    );
    let height = median(lines.iter().map(|l| l.height).collect()).max(1.0);
    let mut placed: Vec<(f32, &Line)> = lines.iter().map(|l| (l.y - slope * l.x, l)).collect();
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut groups: Vec<(f32, Vec<&Line>)> = Vec::new();
    for (y, line) in placed {
        match groups.last_mut() {
            Some((center, members)) if (y - *center).abs() <= 0.6 * height => {
                members.push(line);
                let count = members.len() as f32;
                *center += (y - *center) / count;
            }
            _ => groups.push((y, vec![line])),
        }
    }
    groups
        .into_iter()
        .map(|(_, mut members)| {
            members.sort_by(|a, b| a.x.total_cmp(&b.x));
            members
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("  ")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Liest eine Datei, etwa zum Prüfen von Änderungen an der Erkennung:
    /// `BILD=foto.jpg cargo test liest_datei -- --ignored --nocapture`
    #[test]
    #[ignore = "braucht eine Datei"]
    fn liest_datei() {
        let bytes = std::fs::read(std::env::var("BILD").unwrap()).unwrap();
        let start = std::time::Instant::now();
        let scan = scan(&bytes, crate::bescheid::badness, &|_, _| {}).unwrap();
        println!(
            "{}\n{:#?}\n{:?}",
            scan.rows.join("\n"),
            scan.table,
            start.elapsed()
        );
    }

    fn line(text: &str, x: f32, y: f32, width: f32) -> Line {
        Line {
            text: text.into(),
            x,
            y,
            width,
            height: 28.0,
            slope: -0.015,
        }
    }

    #[test]
    fn joins_columns_of_a_tilted_page() {
        // Die rechte Spalte liegt auf dem Foto 19 px höher als die linke
        let lines = [
            line("386 40 E 0.00E 38640 E", 2024.0, 2020.0, 610.0),
            line(
                "2024 01.08.-31.12. Schmutzwassergebuhr",
                745.0,
                2039.0,
                810.0,
            ),
            line("81 33E 0.00E 81.33E", 2029.0, 2061.0, 600.0),
            line(
                "2024 01.08.-31.12. Niederschlagswasser",
                744.0,
                2078.0,
                805.0,
            ),
            line("Gesamt 1.204.56 E", 2154.0, 2329.0, 360.0),
        ];
        assert_eq!(
            rows(&lines),
            vec![
                "2024 01.08.-31.12. Schmutzwassergebuhr  386 40 E 0.00E 38640 E",
                "2024 01.08.-31.12. Niederschlagswasser  81 33E 0.00E 81.33E",
                "Gesamt 1.204.56 E",
            ]
        );
    }

    #[test]
    fn detects_file_kinds() {
        assert_eq!(Kind::detect(b"%PDF-1.7"), Some(Kind::Pdf));
        assert_eq!(Kind::detect(&[0xff, 0xd8, 0xff, 0xe0]), Some(Kind::Jpeg));
        assert_eq!(Kind::detect(b"\x89PNG\r\n"), Some(Kind::Png));
        assert_eq!(Kind::detect(b"RIFF\0\0\0\0WEBPVP8 "), Some(Kind::Webp));
        assert_eq!(Kind::detect(b"\0\0\0\x18ftypheic"), None);
        assert_eq!(Kind::from_extension("jpg"), Some(Kind::Jpeg));
    }
}
