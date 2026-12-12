//! OCR behind one trait: Apple Vision on macOS, the Tesseract CLI elsewhere (Linux VPS).
use anyhow::{Context, Result};
use serde::Serialize;

/// One recognised line. Box is normalised to 0..1 with the origin at the top-left of the image.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub trait OcrProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// `langs` are ISO 639-1 codes ("id", "en").
    fn recognize(&self, png: &[u8], langs: &[String]) -> Result<Vec<OcrLine>>;
}

/// Apple Vision on macOS; Tesseract everywhere else, or when `OCR_PROVIDER=tesseract`.
pub fn default_provider() -> Box<dyn OcrProvider> {
    #[cfg(target_os = "macos")]
    if std::env::var("OCR_PROVIDER").as_deref() != Ok("tesseract") {
        return Box::new(vision::AppleVision);
    }
    Box::new(Tesseract)
}

pub struct Tesseract;

impl OcrProvider for Tesseract {
    fn name(&self) -> &'static str {
        "tesseract"
    }

    fn recognize(&self, png: &[u8], langs: &[String]) -> Result<Vec<OcrLine>> {
        let input = std::env::temp_dir().join(format!("ojanpdf-ocr-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&input, png)?;
        let langs: Vec<&str> = langs
            .iter()
            .map(|l| match l.as_str() {
                "id" => "ind",
                "en" => "eng",
                other => other,
            })
            .collect();
        let langs = if langs.is_empty() { "ind+eng".to_owned() } else { langs.join("+") };
        let out = std::process::Command::new(std::env::var("TESSERACT_PATH").unwrap_or_else(|_| "tesseract".into()))
            .arg(&input)
            .args(["stdout", "-l", &langs, "tsv"])
            .output();
        let _ = std::fs::remove_file(&input);
        let out = out.context("tesseract not found: install tesseract-ocr (+ tesseract-ocr-ind)")?;
        anyhow::ensure!(out.status.success(), "tesseract failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        parse_tsv(&String::from_utf8_lossy(&out.stdout))
    }
}

/// Groups Tesseract TSV words (level 5) into lines by block/paragraph/line number.
fn parse_tsv(tsv: &str) -> Result<Vec<OcrLine>> {
    let (mut page_w, mut page_h) = (0f32, 0f32);
    let mut lines: Vec<((u32, u32, u32), Vec<String>, [f32; 4])> = Vec::new();
    for row in tsv.lines().skip(1) {
        let c: Vec<&str> = row.split('\t').collect();
        if c.len() < 12 {
            continue;
        }
        let n = |i: usize| c[i].parse::<f32>().unwrap_or(0.0);
        match c[0] {
            "1" => (page_w, page_h) = (n(8), n(9)),
            "5" if !c[11].trim().is_empty() => {
                let key = (n(2) as u32, n(3) as u32, n(4) as u32);
                let b = [n(6), n(7), n(6) + n(8), n(7) + n(9)];
                match lines.last_mut() {
                    Some((k, words, bb)) if *k == key => {
                        words.push(c[11].trim().to_owned());
                        *bb = [bb[0].min(b[0]), bb[1].min(b[1]), bb[2].max(b[2]), bb[3].max(b[3])];
                    }
                    _ => lines.push((key, vec![c[11].trim().to_owned()], b)),
                }
            }
            _ => {}
        }
    }
    anyhow::ensure!(page_w > 0.0 && page_h > 0.0, "unexpected tesseract output");
    Ok(lines
        .into_iter()
        .map(|(_, words, b)| OcrLine {
            text: words.join(" "),
            x: b[0] / page_w,
            y: b[1] / page_h,
            w: (b[2] - b[0]) / page_w,
            h: (b[3] - b[1]) / page_h,
        })
        .collect())
}

#[cfg(target_os = "macos")]
mod vision {
    use super::*;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
    use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};

    pub struct AppleVision;

    impl OcrProvider for AppleVision {
        fn name(&self) -> &'static str {
            "apple-vision"
        }

        fn recognize(&self, png: &[u8], langs: &[String]) -> Result<Vec<OcrLine>> {
            let request = VNRecognizeTextRequest::new();
            request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
            request.setUsesLanguageCorrection(true);

            // Keep only languages this macOS version supports; Indonesian falls back to the Latin model.
            let supported: Vec<String> = unsafe { request.supportedRecognitionLanguagesAndReturnError() }
                .map(|a| a.iter().map(|s| s.to_string()).collect())
                .unwrap_or_default();
            let wanted: Vec<Retained<NSString>> = langs
                .iter()
                .filter_map(|l| supported.iter().find(|s| s.split('-').next() == Some(l)))
                .map(|s| NSString::from_str(s))
                .collect();
            if wanted.is_empty() {
                request.setAutomaticallyDetectsLanguage(true);
            } else {
                request.setRecognitionLanguages(&NSArray::from_retained_slice(&wanted));
            }

            let handler = VNImageRequestHandler::initWithData_options(
                VNImageRequestHandler::alloc(),
                &NSData::with_bytes(png),
                &NSDictionary::new(),
            );
            let requests: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[&**request]);
            handler
                .performRequests_error(&requests)
                .map_err(|e| anyhow::anyhow!("Vision OCR failed: {}", e.localizedDescription()))?;

            let mut lines = Vec::new();
            for obs in request.results().iter().flat_map(|r| r.iter()) {
                let Some(best) = obs.topCandidates(1).firstObject() else { continue };
                let b = unsafe { obs.boundingBox() }; // normalised, origin bottom-left
                lines.push(OcrLine {
                    text: best.string().to_string(),
                    x: b.origin.x as f32,
                    y: (1.0 - b.origin.y - b.size.height) as f32,
                    w: b.size.width as f32,
                    h: b.size.height as f32,
                });
            }
            // Vision returns lines roughly in reading order already; sort top-to-bottom to be sure.
            lines.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
            Ok(lines)
        }
    }

    use objc2::rc::Retained;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_lines() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
            1\t1\t0\t0\t0\t0\t0\t0\t1000\t500\t-1\t\n\
            5\t1\t1\t1\t1\t1\t100\t50\t200\t40\t96\tHalo\n\
            5\t1\t1\t1\t1\t2\t320\t55\t180\t40\t95\tdunia\n\
            5\t1\t1\t1\t2\t1\t100\t150\t100\t40\t90\tBaris\n\
            5\t1\t1\t1\t2\t2\t220\t150\t100\t40\t90\t \n";
        let lines = parse_tsv(tsv).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], OcrLine { text: "Halo dunia".into(), x: 0.1, y: 0.1, w: 0.4, h: 0.09 });
        assert_eq!(lines[1].text, "Baris");
        assert!(parse_tsv("level\n").is_err());
    }
}
