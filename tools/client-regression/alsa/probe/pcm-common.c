#define _POSIX_C_SOURCE 200809L
#include <alloca.h>
#include "pcm-common.h"
#include <stdio.h>

static int report_error(const char *role, const char *operation, int error)
{
    fprintf(stderr, "%s: %s: %s (%d)\n", role, operation,
            snd_strerror(error), error);
    return error;
}

#define CHECK(endpoint, operation, expression) \
    do { \
        int error = (expression); \
        if (error < 0) \
            return report_error((endpoint)->role, (operation), error); \
    } while (0)

int configure(struct endpoint *endpoint)
{
    snd_pcm_hw_params_t *hw;
    snd_pcm_sw_params_t *sw;
    snd_pcm_uframes_t buffer;
    snd_pcm_uframes_t period = 128;
    snd_pcm_uframes_t start_threshold;
    snd_pcm_uframes_t avail_min;
    unsigned int rate = 48000;
    unsigned int channels;
    snd_pcm_format_t format;
    snd_pcm_access_t access;
    int direction = 0;

    snd_pcm_hw_params_alloca(&hw);
    snd_pcm_sw_params_alloca(&sw);

    CHECK(endpoint, "open", snd_pcm_open(&endpoint->pcm, endpoint->device,
                                         endpoint->stream, SND_PCM_NONBLOCK));
    CHECK(endpoint, "hw_params_any", snd_pcm_hw_params_any(endpoint->pcm, hw));
    CHECK(endpoint, "channels", snd_pcm_hw_params_set_channels(endpoint->pcm, hw, 2));
    CHECK(endpoint, "rate", snd_pcm_hw_params_set_rate_near(endpoint->pcm, hw, &rate, &direction));
    CHECK(endpoint, "format", snd_pcm_hw_params_set_format(endpoint->pcm, hw, SND_PCM_FORMAT_S16));
    CHECK(endpoint, "access", snd_pcm_hw_params_set_access(endpoint->pcm, hw, endpoint->access));
    CHECK(endpoint, "buffer", snd_pcm_hw_params_set_buffer_size(endpoint->pcm, hw, endpoint->buffer));
    direction = 0;
    CHECK(endpoint, "period", snd_pcm_hw_params_set_period_size_near(endpoint->pcm, hw, &period, &direction));
    CHECK(endpoint, "install hw_params", snd_pcm_hw_params(endpoint->pcm, hw));
    CHECK(endpoint, "current hw_params", snd_pcm_hw_params_current(endpoint->pcm, hw));
    CHECK(endpoint, "get rate", snd_pcm_hw_params_get_rate(hw, &rate, &direction));
    CHECK(endpoint, "get channels", snd_pcm_hw_params_get_channels(hw, &channels));
    CHECK(endpoint, "get format", snd_pcm_hw_params_get_format(hw, &format));
    CHECK(endpoint, "get access", snd_pcm_hw_params_get_access(hw, &access));
    CHECK(endpoint, "get buffer", snd_pcm_hw_params_get_buffer_size(hw, &buffer));
    CHECK(endpoint, "get period", snd_pcm_hw_params_get_period_size(hw, &period, &direction));
    CHECK(endpoint, "current sw_params", snd_pcm_sw_params_current(endpoint->pcm, sw));

    if (endpoint->access == SND_PCM_ACCESS_MMAP_INTERLEAVED) {
        CHECK(endpoint, "start threshold", snd_pcm_sw_params_set_start_threshold(endpoint->pcm, sw, buffer - period));
        CHECK(endpoint, "avail_min", snd_pcm_sw_params_set_avail_min(endpoint->pcm, sw, period));
        CHECK(endpoint, "install sw_params", snd_pcm_sw_params(endpoint->pcm, sw));
        CHECK(endpoint, "current sw_params", snd_pcm_sw_params_current(endpoint->pcm, sw));
    }

    CHECK(endpoint, "get start threshold", snd_pcm_sw_params_get_start_threshold(sw, &start_threshold));
    CHECK(endpoint, "get avail_min", snd_pcm_sw_params_get_avail_min(sw, &avail_min));
    printf("%s device=%s rate=%u channels=%u format=%s access=%s buffer=%lu period=%lu start_threshold=%lu avail_min=%lu\n",
           endpoint->role, endpoint->device, rate, channels,
           snd_pcm_format_name(format), snd_pcm_access_name(access),
           (unsigned long)buffer, (unsigned long)period,
           (unsigned long)start_threshold, (unsigned long)avail_min);
    fflush(stdout);
    return 0;
}

int close_endpoints(struct endpoint *endpoints, size_t count)
{
    int result = 0;
    for (size_t i = count; i > 0; --i) {
        if (endpoints[i - 1].pcm != NULL) {
            int error = snd_pcm_close(endpoints[i - 1].pcm);
            if (error < 0) {
                report_error(endpoints[i - 1].role, "close", error);
                result = 1;
            }
        }
    }
    return result;
}
