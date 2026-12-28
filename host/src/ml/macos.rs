//! macOS Core ML implementation for the MIL `resample` warp model.
//!
//! APIs checked against downloaded `objc2-core-ml` 0.3.2,
//! `objc2-core-video` 0.3.2, and `objc2-foundation` 0.3.2 sources. Not yet
//! compiled/run on macOS; see crate-level uncertainties and blockers.

use super::{validate_warp_inputs, MlError, WarpOutput};
use crate::capture::Frame;
use crate::config::MlConfig;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::AnyThread;
use objc2_core_ml::{
    MLComputeUnits, MLDictionaryFeatureProvider, MLFeatureProvider, MLFeatureValue, MLModel,
    MLModelConfiguration, MLMultiArray, MLMultiArrayDataType,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};
use std::time::Duration;

pub struct CoreMlModel {
    config: MlConfig,
    model: Retained<MLModel>,
    image_key: Retained<NSString>,
    coords_key: Retained<NSString>,
    output_key: Retained<NSString>,
}

impl CoreMlModel {
    /// Load a compiled `.mlmodelc` with compute units restricted to CPU + ANE.
    pub fn load(config: &MlConfig) -> Result<Self, MlError> {
        let path = config
            .warp_model_path
            .as_ref()
            .ok_or_else(|| MlError::ModelLoad("ml.warp_model_path is not configured".into()))?;
        let path_str = path
            .to_str()
            .ok_or_else(|| MlError::ModelLoad("model path is not valid UTF-8".into()))?;

        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);

        let model_config = unsafe { MLModelConfiguration::new() };
        unsafe {
            model_config.setComputeUnits(MLComputeUnits::CPUAndNeuralEngine);
        }
        let model = unsafe {
            MLModel::modelWithContentsOfURL_configuration_error(&url, &model_config)
        }
        .map_err(|err| MlError::ModelLoad(err.to_string()))?;

        let image_key = NSString::from_str(&config.image_input_name);
        let coords_key = NSString::from_str(&config.coords_input_name);
        let output_key = NSString::from_str(&config.output_name);

        // Validate configured feature names against the model description early.
        let description = unsafe { model.modelDescription() };
        let inputs = unsafe { description.inputDescriptionsByName() };
        let outputs = unsafe { description.outputDescriptionsByName() };
        if inputs.objectForKey(&image_key).is_none() {
            return Err(MlError::MissingFeature(config.image_input_name.clone()));
        }
        if inputs.objectForKey(&coords_key).is_none() {
            return Err(MlError::MissingFeature(config.coords_input_name.clone()));
        }
        if outputs.objectForKey(&output_key).is_none() {
            return Err(MlError::MissingFeature(config.output_name.clone()));
        }

        Ok(Self {
            config: config.clone(),
            model,
            image_key,
            coords_key,
            output_key,
        })
    }

    pub fn config(&self) -> &MlConfig {
        &self.config
    }

    /// Run the warp model on `frame` with a fp32 `[1, out_height, out_width, 2]`
    /// coordinate grid. Output may be an image/`CVPixelBuffer` (preferred) or a
    /// Float32 multi-array.
    #[allow(deprecated)] // MLMultiArray::dataPointer is deprecated in 0.3.2 but bound.
    pub fn predict_warp(
        &self,
        frame: &Frame,
        coords: &[f32],
        out_width: usize,
        out_height: usize,
    ) -> Result<WarpOutput, MlError> {
        validate_warp_inputs(out_width, out_height, coords)?;
        let expected = out_width
            .checked_mul(out_height)
            .and_then(|n| n.checked_mul(2))
            .ok_or_else(|| MlError::InvalidInput("coordinate grid size overflows".into()))?;
        if coords.len() != expected {
            return Err(MlError::InvalidInput(format!(
                "coordinate grid has {} values, expected {expected}",
                coords.len()
            )));
        }

        // Build MLMultiArray with shape [1, out_height, out_width, 2], Float32.
        let shape = NSArray::from_retained_slice(&[
            NSNumber::new_usize(1),
            NSNumber::new_usize(out_height),
            NSNumber::new_usize(out_width),
            NSNumber::new_usize(2),
        ]);
        let coords_array = unsafe {
            MLMultiArray::initWithShape_dataType_error(
                MLMultiArray::alloc(),
                &shape,
                MLMultiArrayDataType::Float32,
            )
        }
        .map_err(|err| MlError::InvalidInput(err.to_string()))?;

        let actual_count = unsafe { coords_array.count() } as usize;
        if actual_count != coords.len() {
            return Err(MlError::InvalidInput(format!(
                "MLMultiArray count {actual_count} != coordinate count {}",
                coords.len()
            )));
        }
        let dtype = unsafe { coords_array.dataType() };
        if dtype != MLMultiArrayDataType::Float32 {
            return Err(MlError::InvalidInput(
                "coordinate MLMultiArray is not Float32".into(),
            ));
        }
        let strides = unsafe { coords_array.strides() };
        if strides.count() != 4 {
            return Err(MlError::InvalidInput(
                "coordinate MLMultiArray does not have rank 4".into(),
            ));
        }
        let expected_strides = [
            out_height
                .checked_mul(out_width)
                .and_then(|n| n.checked_mul(2))
                .ok_or_else(|| MlError::InvalidInput("grid size overflows".into()))?,
            out_width * 2,
            2,
            1,
        ];
        for (i, expected_stride) in expected_strides.iter().enumerate() {
            let stride = strides.objectAtIndex(i).as_usize();
            if stride != *expected_stride {
                return Err(MlError::InvalidInput(format!(
                    "coordinate MLMultiArray is not contiguous (stride[{i}]={stride}, expected {expected_stride})"
                )));
            }
        }
        {
            let ptr = unsafe { coords_array.dataPointer() };
            // SAFETY: shape/strides were checked contiguous, capacity is
            // coords.len() f32s (first-major contiguous layout).
            unsafe {
                std::ptr::copy_nonoverlapping(
                    coords.as_ptr(),
                    ptr.as_ptr().cast::<f32>(),
                    coords.len(),
                );
            }
        }

        // Feature values: image (pixel buffer) + coordinate tensor (multi-array).
        let image_value = unsafe { MLFeatureValue::featureValueWithPixelBuffer(frame.pixel_buffer()) };
        let coords_value = unsafe { MLFeatureValue::featureValueWithMultiArray(&coords_array) };
        let objects: Vec<Retained<AnyObject>> = vec![image_value.into(), coords_value.into()];
        let input_dict = NSDictionary::<NSString, AnyObject>::from_retained_objects(
            &[&*self.image_key, &*self.coords_key],
            &objects,
        );
        let provider = unsafe {
            MLDictionaryFeatureProvider::initWithDictionary_error(
                MLDictionaryFeatureProvider::alloc(),
                &input_dict,
            )
        }
        .map_err(|err| MlError::InvalidInput(err.to_string()))?;

        let output = unsafe {
            self.model
                .predictionFromFeatures_error(ProtocolObject::from_ref(&*provider))
        }
        .map_err(|err| MlError::Prediction(err.to_string()))?;

        let value = unsafe { output.featureValueForName(&self.output_key) }
            .ok_or_else(|| MlError::MissingFeature(self.config.output_name.clone()))?;

        // Preferred: image / CVPixelBuffer output from the MIL resample op.
        if let Some(buffer) = unsafe { value.imageBufferValue() } {
            let out_frame = Frame::from_pixel_buffer(buffer.into(), Duration::ZERO);
            if out_frame.width() != out_width || out_frame.height() != out_height {
                return Err(MlError::WrongOutputType(format!(
                    "pixel buffer output is {}x{}, expected {out_width}x{out_height}",
                    out_frame.width(),
                    out_frame.height()
                )));
            }
            return Ok(WarpOutput::PixelBuffer(out_frame));
        }

        // Fallback: Float32 MLMultiArray tensor output.
        if let Some(array) = unsafe { value.multiArrayValue() } {
            let (shape_vec, data) = read_float32_multiarray(&array)?;
            return Ok(WarpOutput::Tensor {
                shape: shape_vec,
                data,
            });
        }

        Err(MlError::WrongOutputType(
            "feature is neither an image buffer nor a multi-array".into(),
        ))
    }
}

#[allow(deprecated)] // MLMultiArray::dataPointer is deprecated in 0.3.2.
fn read_float32_multiarray(array: &MLMultiArray) -> Result<(Vec<usize>, Vec<f32>), MlError> {
    let dtype = unsafe { array.dataType() };
    if dtype != MLMultiArrayDataType::Float32 {
        return Err(MlError::WrongOutputType(
            "multi-array output is not Float32".into(),
        ));
    }
    let shape_array = unsafe { array.shape() };
    let mut shape = Vec::with_capacity(shape_array.count());
    let mut expected: Option<usize> = Some(1);
    for i in 0..shape_array.count() {
        let dim = shape_array.objectAtIndex(i).as_usize();
        expected = expected.and_then(|acc| acc.checked_mul(dim));
        shape.push(dim);
    }
    let count = unsafe { array.count() } as usize;
    if expected != Some(count) {
        return Err(MlError::WrongOutputType(format!(
            "multi-array shape {shape:?} does not match count {count}"
        )));
    }
    let ptr = unsafe { array.dataPointer() };
    // SAFETY: count elements of f32, pointer valid for the array's lifetime.
    let data = unsafe { std::slice::from_raw_parts(ptr.as_ptr().cast::<f32>(), count).to_vec() };
    Ok((shape, data))
}

