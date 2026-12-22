//! OpenH264 (Cisco, 소프트웨어) H.264 인코더 — 저수준 API 직접 사용.
//!
//! - 화면을 여러 슬라이스로 나눠 여러 코어에서 동시에 인코딩 (지연 최소화)
//! - Constrained Baseline 프로파일 → 맥의 VideoToolbox 하드웨어 디코더가 그대로 처리
//! - GPU 를 쓰지 않으므로 다른 프로그램이 GPU 를 많이 쓰고 있어도 영향이 없다
//! - SPS 에 BT.709 색 정보(VUI)를 기록해 맥에서 색이 정확하게 나온다

use std::os::raw::{c_int, c_void};
use std::ptr::null_mut;

use openh264_sys2::source::APILoader;
use openh264_sys2::*;

use crate::convert::I420;
use crate::encoder::{EncodeError, EncodeSettings, RcMode};

pub struct H264 {
    enc: *mut ISVCEncoder,
    width: usize,
    height: usize,
    settings: EncodeSettings,
    info: Box<SFrameBSInfo>,
    initialized: bool,
}

// 인코더는 한 스레드(영상 스레드)에서만 사용한다.
unsafe impl Send for H264 {}

macro_rules! vcall {
    ($enc:expr, $f:ident $(, $arg:expr)*) => {
        ((**$enc).$f.expect(stringify!($f)))($enc $(, $arg)*)
    };
}

fn bps(kbps: u32) -> c_int {
    kbps.saturating_mul(1000).min(i32::MAX as u32) as c_int
}

impl H264 {
    pub fn new(s: &EncodeSettings) -> Result<Self, EncodeError> {
        let mut enc: *mut ISVCEncoder = null_mut();
        let rv = unsafe { APILoader::WelsCreateSVCEncoder(&mut enc) };
        if rv != 0 || enc.is_null() {
            return Err(EncodeError(format!("WelsCreateSVCEncoder 실패 ({rv})")));
        }
        Ok(H264 { enc, width: 0, height: 0, settings: *s, info: Box::default(), initialized: false })
    }

    fn init(&mut self, width: usize, height: usize) -> Result<(), EncodeError> {
        let s = &self.settings;
        let bps = bps(s.bitrate_kbps);
        unsafe {
            if self.initialized {
                vcall!(self.enc, Uninitialize);
                self.initialized = false;
            }
            let mut level: c_int = WELS_LOG_ERROR as c_int;
            vcall!(self.enc, SetOption, ENCODER_OPTION_TRACE_LEVEL, (&mut level as *mut c_int).cast::<c_void>());

            let mut p = SEncParamExt::default();
            vcall!(self.enc, GetDefaultParams, &mut p);
            p.iUsageType = if s.screen { SCREEN_CONTENT_REAL_TIME } else { CAMERA_VIDEO_REAL_TIME };
            p.iPicWidth = width as c_int;
            p.iPicHeight = height as c_int;
            p.iTargetBitrate = bps;
            p.iMaxBitrate = UNSPECIFIED_BIT_RATE as c_int;
            p.iRCMode = match s.rc {
                RcMode::Quality => RC_QUALITY_MODE,
                RcMode::Bitrate => RC_BITRATE_MODE,
                RcMode::Buffer => RC_BUFFERBASED_MODE,
            };
            p.fMaxFrameRate = s.fps as f32;
            p.iTemporalLayerNum = 1;
            p.iSpatialLayerNum = 1;
            p.iComplexityMode = match s.complexity {
                0 => LOW_COMPLEXITY,
                2 => HIGH_COMPLEXITY,
                _ => MEDIUM_COMPLEXITY,
            };
            p.uiIntraPeriod = 0;
            p.eSpsPpsIdStrategy = CONSTANT_ID;
            p.bEnableFrameSkip = false; // 프레임 속도는 ACK 기반 흐름 제어가 담당
            p.iMinQp = s.qp_min.min(51) as c_int;
            p.iMaxQp = s.qp_max.clamp(s.qp_min.min(51), 51) as c_int;
            p.iMultipleThreadIdc = s.threads.max(1);
            p.bUseLoadBalancing = true;
            p.iLoopFilterDisableIdc = 0;
            p.bEnableDenoise = false;
            p.bEnableBackgroundDetection = !s.screen;
            p.bEnableAdaptiveQuant = false;
            p.bEnableSceneChangeDetect = s.screen;
            p.bEnableLongTermReference = false;

            let l = &mut p.sSpatialLayers[0];
            l.iVideoWidth = width as c_int;
            l.iVideoHeight = height as c_int;
            l.fFrameRate = s.fps as f32;
            l.iSpatialBitrate = bps;
            l.iMaxSpatialBitrate = UNSPECIFIED_BIT_RATE as c_int;
            if s.threads > 1 {
                l.sSliceArgument.uiSliceMode = SM_FIXEDSLCNUM_SLICE;
                l.sSliceArgument.uiSliceNum = s.threads as u32;
            } else {
                l.sSliceArgument.uiSliceMode = SM_SINGLE_SLICE;
                l.sSliceArgument.uiSliceNum = 1;
            }
            // VUI: BT.709, 제한 범위 (convert.rs 와 일치)
            l.bVideoSignalTypePresent = true;
            l.uiVideoFormat = 5; // unspecified
            l.bFullRange = false;
            l.bColorDescriptionPresent = true;
            l.uiColorPrimaries = 1;
            l.uiTransferCharacteristics = 1;
            l.uiColorMatrix = 1;

            let rv = vcall!(self.enc, InitializeExt, &p);
            if rv != 0 {
                return Err(EncodeError(format!("InitializeExt 실패 ({rv}) {width}x{height}")));
            }
            let mut fmt: c_int = videoFormatI420 as c_int;
            vcall!(self.enc, SetOption, ENCODER_OPTION_DATAFORMAT, (&mut fmt as *mut c_int).cast::<c_void>());
        }
        self.width = width;
        self.height = height;
        self.initialized = true;
        Ok(())
    }

    /// 인코딩하는 도중에 비트레이트를 바꾼다 (키프레임을 새로 만들지 않는다)
    pub fn set_bitrate(&mut self, kbps: u32) {
        if kbps == self.settings.bitrate_kbps {
            return;
        }
        self.settings.bitrate_kbps = kbps;
        if self.initialized {
            let mut b = SBitrateInfo { iLayer: SPATIAL_LAYER_ALL, iBitrate: bps(kbps) };
            unsafe {
                vcall!(self.enc, SetOption, ENCODER_OPTION_BITRATE, (&mut b as *mut SBitrateInfo).cast::<c_void>());
            }
        }
    }

    /// 한 프레임 인코딩. 결과(Annex-B)를 `out` 에 쓰고 키프레임 여부를 반환.
    pub fn encode(&mut self, img: &I420, force_key: bool, timestamp_ms: u64, out: &mut Vec<u8>) -> Result<bool, EncodeError> {
        if !self.initialized || img.width != self.width || img.height != self.height {
            self.init(img.width, img.height)?;
        } else if force_key {
            unsafe {
                vcall!(self.enc, ForceIntraFrame, true);
            }
        }
        let pic = SSourcePicture {
            iColorFormat: videoFormatI420 as c_int,
            iStride: [img.width as c_int, (img.width / 2) as c_int, (img.width / 2) as c_int, 0],
            pData: [img.y.as_ptr().cast_mut(), img.u.as_ptr().cast_mut(), img.v.as_ptr().cast_mut(), null_mut()],
            iPicWidth: img.width as c_int,
            iPicHeight: img.height as c_int,
            uiTimeStamp: timestamp_ms as i64,
            bPsnrY: false,
            bPsnrU: false,
            bPsnrV: false,
        };
        let info: &mut SFrameBSInfo = &mut self.info;
        let rv = unsafe { vcall!(self.enc, EncodeFrame, &pic, info as *mut SFrameBSInfo) };
        if rv != 0 {
            return Err(EncodeError(format!("EncodeFrame 실패 ({rv})")));
        }
        out.clear();
        if info.eFrameType == videoFrameTypeSkip {
            return Ok(false);
        }
        for li in 0..info.iLayerNum.max(0) as usize {
            let layer = &info.sLayerInfo[li];
            let mut size = 0usize;
            for ni in 0..layer.iNalCount.max(0) as usize {
                size += unsafe { *layer.pNalLengthInByte.add(ni) } as usize;
            }
            if size > 0 {
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(layer.pBsBuf, size) });
            }
        }
        Ok(info.eFrameType == videoFrameTypeIDR || info.eFrameType == videoFrameTypeI)
    }
}

impl Drop for H264 {
    fn drop(&mut self) {
        unsafe {
            if self.initialized {
                vcall!(self.enc, Uninitialize);
            }
            APILoader::WelsDestroySVCEncoder(self.enc);
        }
    }
}
