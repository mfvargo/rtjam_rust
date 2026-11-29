#ifndef PCM_COMMON_H
#define PCM_COMMON_H

#include <alsa/asoundlib.h>

struct endpoint {
    const char *role;
    const char *device;
    snd_pcm_stream_t stream;
    snd_pcm_access_t access;
    snd_pcm_uframes_t buffer;
    snd_pcm_t *pcm;
};

int configure(struct endpoint *endpoint);
int close_endpoints(struct endpoint *endpoints, size_t count);

#endif
