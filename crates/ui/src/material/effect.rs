use super::E_PENDING;
use std::sync::Mutex;
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
    },
    UI::Composition::{
        CompositionEffectBrush, CompositionEffectFactory, CompositionEffectFactoryLoadStatus,
        CompositionEffectSourceParameter, Compositor,
    },
    Win32::{
        Foundation::{E_BOUNDS, E_FAIL, E_INVALIDARG, E_POINTER},
        Graphics::Direct2D::{
            CLSID_D2D1GaussianBlur, CLSID_D2D1Saturation, Common::D2D1_BORDER_MODE_HARD,
            D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED,
        },
        System::WinRT::Graphics::Direct2D::{
            GRAPHICS_EFFECT_PROPERTY_MAPPING, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
            IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
        },
    },
    core::{Error, GUID, HSTRING, Interface, PCWSTR, Result, implement},
};
use windows_collections::IIterable;

enum Property {
    Float(f32),
    Uint32(u32),
}

// Property order and boxed types are part of the Direct2D interop contract.
const GAUSSIAN_PROPERTIES: &[(&str, Property)] = &[
    (
        "BlurAmount",
        Property::Float(crate::Appearance::DEFAULT_GAUSSIAN_SIGMA_DIP as f32),
    ),
    (
        "Optimization",
        Property::Uint32(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32),
    ),
    (
        "BorderMode",
        Property::Uint32(D2D1_BORDER_MODE_HARD.0 as u32),
    ),
];
const SATURATION_PROPERTIES: &[(&str, Property)] = &[("Saturation", Property::Float(1.6))];

/// A one-input Direct2D effect description compiled by Windows Composition.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct BackdropEffect {
    id: GUID,
    name: Mutex<HSTRING>,
    properties: &'static [(&'static str, Property)],
    input: IGraphicsEffectSource,
}

impl IGraphicsEffectSource_Impl for BackdropEffect_Impl {}

impl IGraphicsEffect_Impl for BackdropEffect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn SetName(&self, value: &HSTRING) -> Result<()> {
        *self.name.lock().unwrap_or_else(|e| e.into_inner()) = value.clone();
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for BackdropEffect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }

    fn GetNamedPropertyMapping(
        &self,
        name: &PCWSTR,
        index: *mut u32,
        mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        if name.is_null() || index.is_null() || mapping.is_null() {
            return Err(E_POINTER.into());
        }
        let name = unsafe { name.as_wide() };
        let position = self
            .properties
            .iter()
            .position(|(key, _)| name.iter().copied().eq(key.encode_utf16()))
            .ok_or_else(|| Error::from(E_INVALIDARG))?;
        unsafe {
            *index = position as u32;
            *mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT;
        }
        Ok(())
    }

    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.properties.len() as u32)
    }

    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match self.properties.get(index as usize) {
            Some((_, Property::Float(value))) => PropertyValue::CreateSingle(*value)?.cast(),
            Some((_, Property::Uint32(value))) => PropertyValue::CreateUInt32(*value)?.cast(),
            None => Err(E_BOUNDS.into()),
        }
    }

    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }

    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        if index == 0 {
            Ok(self.input.clone())
        } else {
            Err(E_BOUNDS.into())
        }
    }
}

const BACKDROP_SOURCE: &str = "Desktop";
pub(super) const BLUR_AMOUNT: &str = "BackdropBlur.BlurAmount";

pub(super) fn backdrop_factory(compositor: &Compositor) -> Result<CompositionEffectFactory> {
    let parameter = CompositionEffectSourceParameter::Create(&HSTRING::from(BACKDROP_SOURCE))?;
    let blur: IGraphicsEffectSource = BackdropEffect {
        id: CLSID_D2D1GaussianBlur,
        name: Mutex::new(HSTRING::from("BackdropBlur")),
        properties: GAUSSIAN_PROPERTIES,
        input: parameter.cast()?,
    }
    .into();
    let graph: IGraphicsEffect = BackdropEffect {
        id: CLSID_D2D1Saturation,
        name: Mutex::new(HSTRING::from("BackdropSaturation")),
        properties: SATURATION_PROPERTIES,
        input: blur,
    }
    .into();
    let adjustable: IIterable<HSTRING> = vec![HSTRING::from(BLUR_AMOUNT)].into();
    compositor.CreateEffectFactoryWithProperties(&graph, &adjustable)
}

pub(super) fn loaded_brush(
    factory: &CompositionEffectFactory,
) -> Result<Option<CompositionEffectBrush>> {
    let status = factory.LoadStatus()?;
    let error = factory.ExtendedError()?;
    if status == CompositionEffectFactoryLoadStatus::Pending {
        if error != E_PENDING {
            error.ok()?;
        }
        return Ok(None);
    }
    error.ok()?;
    if status != CompositionEffectFactoryLoadStatus::Success {
        return Err(Error::new(
            E_FAIL,
            "Windows 无法加载桌面背景高斯模糊与饱和度效果",
        ));
    }

    let brush = factory.CreateBrush()?;
    brush.SetSourceParameter(
        &HSTRING::from(BACKDROP_SOURCE),
        &factory.Compositor()?.CreateHostBackdropBrush()?,
    )?;
    Ok(Some(brush))
}
