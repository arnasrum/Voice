//! Raw opusic-sys wrapper exposing libopus 1.6 controls that the safe
//! `opus` crate does not expose: DRED encoding/decoding, neural deep PLC,
//! and OSCE bandwidth extension.

use std::fmt;

use opusic_sys as ffi;

const DECODER_COMPLEXITY: i32 = 7;
const DEFAULT_DRED_FRAMES: i32 = 0;
const MAX_DRED_FRAMES: i32 = 104;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Error(pub i32);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Opus error {}", self.0)
    }
}

pub(crate) type Result<T, E = Error> = std::result::Result<T, E>;

fn check(code: i32) -> Result<i32> {
    if code < 0 { Err(Error(code)) } else { Ok(code) }
}

fn channel_count(channels: opus::Channels) -> i32 {
    match channels {
        opus::Channels::Mono => 1,
        opus::Channels::Stereo => 2,
    }
}

fn application_raw(mode: opus::Application) -> i32 {
    match mode {
        opus::Application::Voip => ffi::OPUS_APPLICATION_VOIP,
        opus::Application::Audio => ffi::OPUS_APPLICATION_AUDIO,
        opus::Application::LowDelay => ffi::OPUS_APPLICATION_RESTRICTED_LOWDELAY,
    }
}

#[cfg(test)]
fn application_from_raw(value: i32) -> Result<opus::Application> {
    match value {
        ffi::OPUS_APPLICATION_VOIP => Ok(opus::Application::Voip),
        ffi::OPUS_APPLICATION_AUDIO => Ok(opus::Application::Audio),
        ffi::OPUS_APPLICATION_RESTRICTED_LOWDELAY => Ok(opus::Application::LowDelay),
        other => Err(Error(other)),
    }
}

#[cfg(test)]
fn signal_from_raw(value: i32) -> Result<opus::Signal> {
    match value {
        ffi::OPUS_AUTO => Ok(opus::Signal::Auto),
        ffi::OPUS_SIGNAL_VOICE => Ok(opus::Signal::Voice),
        ffi::OPUS_SIGNAL_MUSIC => Ok(opus::Signal::Music),
        other => Err(Error(other)),
    }
}

pub(crate) struct Encoder {
    ptr: *mut ffi::OpusEncoder,
    channels: usize,
}

unsafe impl Send for Encoder {}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { ffi::opus_encoder_destroy(self.ptr) }
    }
}

impl Encoder {
    pub(crate) fn new(
        sample_rate: u32,
        channels: opus::Channels,
        mode: opus::Application,
    ) -> Result<Self> {
        let mut error = 0;
        let ptr = unsafe {
            ffi::opus_encoder_create(
                sample_rate as i32,
                channel_count(channels),
                application_raw(mode),
                &mut error,
            )
        };
        if error != ffi::OPUS_OK || ptr.is_null() {
            return Err(Error(if error != ffi::OPUS_OK {
                error
            } else {
                ffi::OPUS_ALLOC_FAIL
            }));
        }
        let mut encoder = Self {
            ptr,
            channels: channel_count(channels) as usize,
        };
        encoder.set_dred_duration(DEFAULT_DRED_FRAMES)?;
        Ok(encoder)
    }

    pub(crate) fn encode_float(&mut self, input: &[f32], output: &mut [u8]) -> Result<usize> {
        if input.len() % self.channels != 0 || output.is_empty() {
            return Err(Error(ffi::OPUS_BAD_ARG));
        }
        let len = unsafe {
            ffi::opus_encode_float(
                self.ptr,
                input.as_ptr(),
                (input.len() / self.channels) as i32,
                output.as_mut_ptr(),
                output.len() as i32,
            )
        };
        Ok(check(len)? as usize)
    }

    pub(crate) fn set_bitrate(&mut self, value: opus::Bitrate) -> Result<()> {
        let raw = match value {
            opus::Bitrate::Bits(bits) => bits,
            opus::Bitrate::Max => ffi::OPUS_BITRATE_MAX,
            opus::Bitrate::Auto => ffi::OPUS_AUTO,
        };
        check(unsafe { ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_SET_BITRATE_REQUEST, raw) })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_bitrate(&mut self) -> Result<opus::Bitrate> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_BITRATE_REQUEST, &mut value)
        })?;
        Ok(match value {
            ffi::OPUS_AUTO => opus::Bitrate::Auto,
            ffi::OPUS_BITRATE_MAX => opus::Bitrate::Max,
            bits => opus::Bitrate::Bits(bits),
        })
    }

    pub(crate) fn set_vbr(&mut self, enabled: bool) -> Result<()> {
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_SET_VBR_REQUEST, i32::from(enabled))
        })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_vbr(&mut self) -> Result<bool> {
        let mut value = 0;
        check(unsafe { ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_VBR_REQUEST, &mut value) })?;
        Ok(value != 0)
    }

    pub(crate) fn set_complexity(&mut self, value: i32) -> Result<()> {
        check(unsafe { ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_SET_COMPLEXITY_REQUEST, value) })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_complexity(&mut self) -> Result<i32> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_COMPLEXITY_REQUEST, &mut value)
        })?;
        Ok(value)
    }

    pub(crate) fn set_signal(&mut self, signal: opus::Signal) -> Result<()> {
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_SET_SIGNAL_REQUEST, signal as i32)
        })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_signal(&mut self) -> Result<opus::Signal> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_SIGNAL_REQUEST, &mut value)
        })?;
        signal_from_raw(value)
    }

    pub(crate) fn set_inband_fec(&mut self, enabled: bool) -> Result<()> {
        check(unsafe {
            ffi::opus_encoder_ctl(
                self.ptr,
                ffi::OPUS_SET_INBAND_FEC_REQUEST,
                i32::from(enabled),
            )
        })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_inband_fec(&mut self) -> Result<bool> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_INBAND_FEC_REQUEST, &mut value)
        })?;
        Ok(value != 0)
    }

    pub(crate) fn set_packet_loss_perc(&mut self, value: i32) -> Result<()> {
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST, value)
        })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_packet_loss_perc(&mut self) -> Result<i32> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_PACKET_LOSS_PERC_REQUEST, &mut value)
        })?;
        Ok(value)
    }

    #[cfg(test)]
    pub(crate) fn get_application(&mut self) -> Result<opus::Application> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_APPLICATION_REQUEST, &mut value)
        })?;
        application_from_raw(value)
    }

    pub(crate) fn set_dred_duration(&mut self, frames: i32) -> Result<()> {
        if !(0..=MAX_DRED_FRAMES).contains(&frames) {
            return Err(Error(ffi::OPUS_BAD_ARG));
        }
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_SET_DRED_DURATION_REQUEST, frames)
        })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn get_dred_duration(&mut self) -> Result<i32> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_encoder_ctl(self.ptr, ffi::OPUS_GET_DRED_DURATION_REQUEST, &mut value)
        })?;
        Ok(value)
    }
}

pub(crate) struct Decoder {
    ptr: *mut ffi::OpusDecoder,
    channels: usize,
    dred_decoder: *mut ffi::OpusDREDDecoder,
    dred: *mut ffi::OpusDRED,
}

unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            if !self.dred.is_null() {
                ffi::opus_dred_free(self.dred);
            }
            if !self.dred_decoder.is_null() {
                ffi::opus_dred_decoder_destroy(self.dred_decoder);
            }
            ffi::opus_decoder_destroy(self.ptr);
        }
    }
}

impl Decoder {
    pub(crate) fn new(sample_rate: u32, channels: opus::Channels) -> Result<Self> {
        let channels = channel_count(channels);
        let mut error = 0;
        let ptr = unsafe { ffi::opus_decoder_create(sample_rate as i32, channels, &mut error) };
        if error != ffi::OPUS_OK || ptr.is_null() {
            return Err(Error(if error != ffi::OPUS_OK {
                error
            } else {
                ffi::OPUS_ALLOC_FAIL
            }));
        }
        let mut decoder = Self {
            ptr,
            channels: channels as usize,
            dred_decoder: std::ptr::null_mut(),
            dred: std::ptr::null_mut(),
        };
        // Complexity >= 5 enables neural deep PLC; >= 6/7 enables OSCE
        // LACE/NOLACE, and OSCE BWE runs at complexity >= 4.
        check(unsafe {
            ffi::opus_decoder_ctl(ptr, ffi::OPUS_SET_COMPLEXITY_REQUEST, DECODER_COMPLEXITY)
        })?;
        check(unsafe { ffi::opus_decoder_ctl(ptr, ffi::OPUS_SET_OSCE_BWE_REQUEST, 1) })?;
        let mut error = 0;
        let dred_decoder = unsafe { ffi::opus_dred_decoder_create(&mut error) };
        if error != ffi::OPUS_OK || dred_decoder.is_null() {
            return Err(Error(if error != ffi::OPUS_OK {
                error
            } else {
                ffi::OPUS_ALLOC_FAIL
            }));
        }
        decoder.dred_decoder = dred_decoder;
        let dred = unsafe { ffi::opus_dred_alloc(&mut error) };
        if error != ffi::OPUS_OK || dred.is_null() {
            unsafe {
                if !dred.is_null() {
                    ffi::opus_dred_free(dred);
                }
            }
            return Err(Error(if error != ffi::OPUS_OK {
                error
            } else {
                ffi::OPUS_ALLOC_FAIL
            }));
        }
        decoder.dred = dred;
        Ok(decoder)
    }

    pub(crate) fn decode_float(
        &mut self,
        input: &[u8],
        output: &mut [f32],
        fec: bool,
    ) -> Result<usize> {
        if output.len() % self.channels != 0 {
            return Err(Error(ffi::OPUS_BAD_ARG));
        }
        let ptr = if input.is_empty() {
            std::ptr::null()
        } else {
            input.as_ptr()
        };
        let len = check(unsafe {
            ffi::opus_decode_float(
                self.ptr,
                ptr,
                input.len() as i32,
                output.as_mut_ptr(),
                (output.len() / self.channels) as i32,
                i32::from(fec),
            )
        })?;
        Ok(len as usize)
    }

    pub(crate) fn parse_dred(
        &mut self,
        packet: &[u8],
        max_samples: i32,
        sample_rate: i32,
    ) -> Result<i32> {
        if packet.is_empty() {
            return Ok(0);
        }
        let mut end = 0;
        let available = check(unsafe {
            ffi::opus_dred_parse(
                self.dred_decoder,
                self.dred,
                packet.as_ptr(),
                packet.len() as i32,
                max_samples,
                sample_rate,
                &mut end,
                0,
            )
        })?;
        Ok(available)
    }

    pub(crate) fn decode_dred(
        &mut self,
        offset: i32,
        output: &mut [f32],
        frame_size: usize,
    ) -> Result<usize> {
        if output.len() < frame_size * self.channels {
            return Err(Error(ffi::OPUS_BAD_ARG));
        }
        let decoded = check(unsafe {
            ffi::opus_decoder_dred_decode_float(
                self.ptr,
                self.dred,
                offset,
                output.as_mut_ptr(),
                frame_size as i32,
            )
        })?;
        Ok(decoded as usize)
    }

    #[cfg(test)]
    pub(crate) fn get_complexity(&mut self) -> Result<i32> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_decoder_ctl(self.ptr, ffi::OPUS_GET_COMPLEXITY_REQUEST, &mut value)
        })?;
        Ok(value)
    }

    #[cfg(test)]
    pub(crate) fn get_osce_bwe(&mut self) -> Result<i32> {
        let mut value = 0;
        check(unsafe {
            ffi::opus_decoder_ctl(self.ptr, ffi::OPUS_GET_OSCE_BWE_REQUEST, &mut value)
        })?;
        Ok(value)
    }
}
