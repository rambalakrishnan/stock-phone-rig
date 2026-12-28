//! macOS Vision OCR implementation (`VNRecognizeTextRequest` revision 3).
//!
//! All API names/signatures were checked against the downloaded
//! `objc2-vision` 0.3.2 and `objc2-foundation` 0.3.2 sources. This file has not
//! been compiled on macOS; see crate-level uncertainties.

use super::{roi_to_vision_rect, vision_bbox_to_pixels, OcrError, OcrText, Roi};
use crate::capture::Frame;
use crate::config::{OcrConfig, OcrLevel};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageBasedRequest, VNImageOption, VNImageRequestHandler, VNRecognizeTextRequest,
    VNRecognizeTextRequestRevision3, VNRecognizedTextObservation, VNRequest,
    VNRequestTextRecognitionLevel,
};

fn ns_string_array(values: &[String]) -> Retained<NSArray<NSString>> {
    let strings: Vec<Retained<NSString>> = values.iter().map(|s| NSString::from_str(s)).collect();
    NSArray::from_retained_slice(&strings)
}

pub struct OcrEngine {
    config: OcrConfig,
    level: VNRequestTextRecognitionLevel,
    languages: Retained<NSArray<NSString>>,
    custom_words: Retained<NSArray<NSString>>,
}

impl OcrEngine {
    pub fn new(config: &OcrConfig) -> Result<Self, OcrError> {
        if config.revision != 3 {
            return Err(OcrError::InvalidConfig(
                "only VNRecognizeTextRequest revision 3 is supported",
            ));
        }
        let level = match config.recognition_level {
            OcrLevel::Accurate => VNRequestTextRecognitionLevel::Accurate,
            OcrLevel::Fast => VNRequestTextRecognitionLevel::Fast,
        };
        Ok(Self {
            config: config.clone(),
            level,
            languages: ns_string_array(&config.recognition_languages),
            custom_words: ns_string_array(&config.custom_words),
        })
    }

    pub fn config(&self) -> &OcrConfig {
        &self.config
    }

    /// Run OCR synchronously on `frame`, optionally limited to `roi`
    /// (top-left pixel coordinates of `frame`). Each call is wrapped in an
    /// autorelease pool; callers should throttle with [`super::Throttle`] and
    /// run on a dedicated worker thread (or future recyclable helper process).
    pub fn recognize(&self, frame: &Frame, roi: Option<Roi>) -> Result<Vec<OcrText>, OcrError> {
        let frame_w = frame.width();
        let frame_h = frame.height();
        let vision_roi = match roi {
            Some(roi) => Some(roi_to_vision_rect(roi, frame_w, frame_h)?),
            None => None,
        };

        autoreleasepool(|_pool| -> Result<Vec<OcrText>, OcrError> {
            let request = VNRecognizeTextRequest::new();

            // Inherited VNRequest methods are callable via the generated
            // Deref chain (VNRecognizeTextRequest -> VNImageBasedRequest ->
            // VNRequest).
            unsafe {
                VNRequest::setRevision(&request, VNRecognizeTextRequestRevision3);
            }
            request.setRecognitionLevel(self.level);
            request.setUsesLanguageCorrection(self.config.uses_language_correction);
            request.setMinimumTextHeight(self.config.minimum_text_height);
            request.setRecognitionLanguages(&self.languages);
            request.setCustomWords(&self.custom_words);

            if let Some([x, y, w, h]) = vision_roi {
                let rect = CGRect::new(
                    CGPoint::new(x as f64, y as f64),
                    CGSize::new(w as f64, h as f64),
                );
                unsafe {
                    VNImageBasedRequest::setRegionOfInterest(&request, rect);
                }
            }

            // Empty options dictionary: default Vision options only.
            let options = NSDictionary::<VNImageOption, AnyObject>::new();
            let handler = unsafe {
                VNImageRequestHandler::initWithCVPixelBuffer_options(
                    VNImageRequestHandler::alloc(),
                    frame.pixel_buffer(),
                    &options,
                )
            };

            // performRequests:error: takes NSArray<VNRequest>; upcast the
            // concrete request through its superclass chain.
            let base_request: Retained<VNRequest> = request.clone().into_super().into_super();
            let requests = NSArray::from_retained_slice(&[base_request]);
            handler
                .performRequests_error(&requests)
                .map_err(|err| OcrError::Vision(err.to_string()))?;

            let Some(results) = request.results() else {
                return Ok(Vec::new());
            };

            let count = results.count();
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let observation: Retained<VNRecognizedTextObservation> = results.objectAtIndex(i);
                let candidates = observation.topCandidates(1);
                let Some(candidate) = candidates.firstObject() else {
                    continue;
                };
                let text = candidate.string().to_string();
                if text.is_empty() {
                    continue;
                }
                let confidence = candidate.confidence();
                let rect = unsafe { observation.boundingBox() };
                let bbox_norm = [
                    rect.origin.x as f32,
                    rect.origin.y as f32,
                    rect.size.width as f32,
                    rect.size.height as f32,
                ];
                let bbox_px = vision_bbox_to_pixels(bbox_norm, frame_w, frame_h);
                out.push(OcrText {
                    text,
                    confidence,
                    bbox_norm,
                    bbox_px,
                });
            }
            Ok(out)
        })
    }
}


