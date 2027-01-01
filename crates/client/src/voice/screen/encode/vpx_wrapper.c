// Minimal C shim around libvpx's VP8 realtime encoder so Rust does not need
// to mirror large, version-sensitive vpx structs.
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <vpx/vp8cx.h>
#include <vpx/vpx_encoder.h>

typedef struct {
    vpx_codec_ctx_t codec;
    vpx_codec_enc_cfg_t config;
} voice_vpx;

static void set_error(char *err, size_t cap, const char *message) {
    if (err != NULL && cap > 0) {
        strncpy(err, message, cap - 1);
        err[cap - 1] = '\0';
    }
}

static void codec_error(char *err, size_t cap, vpx_codec_ctx_t *codec, const char *fallback) {
    const char *detail = codec ? vpx_codec_error_detail(codec) : NULL;
    if (detail == NULL && codec != NULL) {
        detail = vpx_codec_error(codec);
    }
    set_error(err, cap, detail != NULL ? detail : fallback);
}

void *voice_vpx_create(int width, int height, int bitrate_kbps, int clock_rate,
                       int screen_content, int max_keyframe_interval,
                       char *err, size_t err_cap) {
    if (width <= 0 || height <= 0 || width % 2 != 0 || height % 2 != 0 || clock_rate <= 0
        || bitrate_kbps <= 0) {
        set_error(err, err_cap, "invalid screen encoder setup");
        return NULL;
    }
    voice_vpx *enc = (voice_vpx *)calloc(1, sizeof(*enc));
    if (enc == NULL) {
        set_error(err, err_cap, "out of memory");
        return NULL;
    }
    vpx_codec_enc_cfg_t *cfg = &enc->config;
    if (vpx_codec_enc_config_default(vpx_codec_vp8_cx(), cfg, 0) != VPX_CODEC_OK) {
        set_error(err, err_cap, "could not configure VP8");
        free(enc);
        return NULL;
    }
    cfg->g_profile = 0;
    cfg->g_w = (unsigned int)width;
    cfg->g_h = (unsigned int)height;
    cfg->g_timebase.num = 1;
    cfg->g_timebase.den = clock_rate;
    cfg->g_lag_in_frames = 0;
    cfg->g_pass = VPX_RC_ONE_PASS;
    cfg->g_threads = 1;
    cfg->rc_target_bitrate = (unsigned int)bitrate_kbps;
    cfg->rc_min_quantizer = 2;
    cfg->rc_max_quantizer = 56;
    cfg->rc_end_usage = VPX_CBR;
    cfg->rc_undershoot_pct = 100;
    cfg->rc_overshoot_pct = 100;
    cfg->rc_buf_initial_sz = 600;
    cfg->rc_buf_optimal_sz = 600;
    cfg->rc_buf_sz = 1000;
    cfg->kf_mode = VPX_KF_AUTO;
    cfg->kf_min_dist = 0;
    cfg->kf_max_dist = max_keyframe_interval > 0 ? (unsigned int)max_keyframe_interval : 150;

    if (vpx_codec_enc_init(&enc->codec, vpx_codec_vp8_cx(), cfg, 0) != VPX_CODEC_OK) {
        codec_error(err, err_cap, &enc->codec, "could not start the VP8 encoder");
        free(enc);
        return NULL;
    }
    vpx_codec_control(&enc->codec, VP8E_SET_CPUUSED, 8);
    vpx_codec_control(&enc->codec, VP8E_SET_MAX_INTRA_BITRATE_PCT, 300);
    vpx_codec_control(&enc->codec, VP8E_SET_STATIC_THRESHOLD, 0);
#ifdef VPX_CTRL_VP8E_SET_SCREEN_CONTENT_MODE
    if (screen_content != 0
        && vpx_codec_control(&enc->codec, VP8E_SET_SCREEN_CONTENT_MODE, 1) != VPX_CODEC_OK) {
        codec_error(err, err_cap, &enc->codec, "could not enable screen content mode");
        vpx_codec_destroy(&enc->codec);
        free(enc);
        return NULL;
    }
#else
    (void)screen_content;
#endif
    return enc;
}

int voice_vpx_set_bitrate(void *ctx, int bitrate_kbps, char *err, size_t err_cap) {
    voice_vpx *enc = (voice_vpx *)ctx;
    enc->config.rc_target_bitrate = (unsigned int)bitrate_kbps;
    if (vpx_codec_enc_config_set(&enc->codec, &enc->config) != VPX_CODEC_OK) {
        codec_error(err, err_cap, &enc->codec, "could not adjust the VP8 encoder");
        return 1;
    }
    return 0;
}

// Returns 0 with a borrowed packet buffer (valid until the next call), or 1 on error.
int voice_vpx_encode(void *ctx, const uint8_t *i420, int width, int height, int64_t pts,
                     uint32_t duration, int force_keyframe, const uint8_t **out_data, size_t *out_len,
                     char *err, size_t err_cap) {
    voice_vpx *enc = (voice_vpx *)ctx;
    *out_data = NULL;
    *out_len = 0;
    vpx_image_t image;
    if (vpx_img_wrap(&image, VPX_IMG_FMT_I420, (unsigned int)width, (unsigned int)height, 1,
                     (unsigned char *)i420) == NULL) {
        set_error(err, err_cap, "could not wrap the screen frame");
        return 1;
    }
    vpx_enc_frame_flags_t flags = force_keyframe ? VPX_EFLAG_FORCE_KF : 0;
    if (vpx_codec_encode(&enc->codec, &image, pts, duration, flags, VPX_DL_REALTIME) != VPX_CODEC_OK) {
        codec_error(err, err_cap, &enc->codec, "could not encode the screen frame");
        return 1;
    }
    vpx_codec_iter_t iter = NULL;
    const vpx_codec_cx_pkt_t *pkt;
    while ((pkt = vpx_codec_get_cx_data(&enc->codec, &iter)) != NULL) {
        if (pkt->kind == VPX_CODEC_CX_FRAME_PKT) {
            *out_data = (const uint8_t *)pkt->data.frame.buf;
            *out_len = (size_t)pkt->data.frame.sz;
            return 0;
        }
    }
    // libvpx may skip emitting a packet for a duplicate/static frame; that's not an error.
    return 0;
}

void voice_vpx_destroy(void *ctx) {
    voice_vpx *enc = (voice_vpx *)ctx;
    if (enc == NULL) {
        return;
    }
    vpx_codec_destroy(&enc->codec);
    free(enc);
}
