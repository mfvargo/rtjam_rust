#include "pcm-common.h"
#include <stdio.h>

int main(int argc, char **argv)
{
    if (argc != 5) {
        fprintf(stderr, "usage: %s FEEDER CLIENT_CAPTURE CLIENT_PLAYBACK RECORDER\n", argv[0]);
        return 2;
    }

    struct endpoint endpoints[] = {
        {"feeder", argv[1], SND_PCM_STREAM_PLAYBACK, SND_PCM_ACCESS_RW_INTERLEAVED, 512, NULL},
        {"client_capture", argv[2], SND_PCM_STREAM_CAPTURE, SND_PCM_ACCESS_RW_INTERLEAVED, 256, NULL},
        {"client_playback", argv[3], SND_PCM_STREAM_PLAYBACK, SND_PCM_ACCESS_MMAP_INTERLEAVED, 512, NULL},
        {"recorder", argv[4], SND_PCM_STREAM_CAPTURE, SND_PCM_ACCESS_RW_INTERLEAVED, 256, NULL},
    };
    int result = 0;
    size_t count = sizeof(endpoints) / sizeof(endpoints[0]);

    for (size_t i = 0; i < count; ++i) {
        if (configure(&endpoints[i]) < 0) {
            result = 1;
            break;
        }
    }
    if (close_endpoints(endpoints, count) != 0)
        result = 1;
    return result;
}
