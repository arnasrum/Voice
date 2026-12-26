#include <alsa/asoundlib.h>

static void voice_quiet_alsa_error(const char *file, int line,
                                   const char *function, int err,
                                   const char *fmt, ...) {
    (void)file;
    (void)line;
    (void)function;
    (void)err;
    (void)fmt;
}

void voice_quiet_alsa_errors(void) {
    snd_lib_error_set_handler(voice_quiet_alsa_error);
}
