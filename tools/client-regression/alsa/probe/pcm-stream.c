#define _POSIX_C_SOURCE 200809L
#include <alloca.h>
#include "pcm-common.h"
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#define BLOCK_FRAMES 128
#define CAPTURE_FRAMES 512
#define DEADLINE_SECONDS 10
#define TRACE_EVENTS 64

struct run {
    atomic_int started;
    atomic_int failed;
    atomic_int finished;
    atomic_ulong written[2];
    atomic_int marker_seen[2];
    struct timespec deadline;
};

struct worker {
    struct run *run;
    struct endpoint *endpoint;
    int cable;
    int16_t left;
    int16_t right;
    int16_t captured[CAPTURE_FRAMES * 2];
    size_t frames;
    struct {
        struct timespec time;
        const char *operation;
        long result;
    } trace[TRACE_EVENTS];
    size_t trace_count;
};

static void fail(struct run *run, const char *role, const char *operation, int error)
{
    if (atomic_exchange(&run->failed, 1) == 0) {
        if (error < 0)
            fprintf(stderr, "%s: %s: %s (%d)\n", role, operation, snd_strerror(error), error);
        else
            fprintf(stderr, "%s: %s\n", role, operation);
    }
}

static int expired(struct run *run)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        fail(run, "clock", "clock_gettime failed", -errno);
        return 1;
    }
    if (now.tv_sec > run->deadline.tv_sec ||
        (now.tv_sec == run->deadline.tv_sec && now.tv_nsec >= run->deadline.tv_nsec)) {
        fail(run, "probe", "deadline exceeded", 0);
        return 1;
    }
    return 0;
}

static void trace(struct worker *worker, const char *operation, long result)
{
    if (worker->trace_count == TRACE_EVENTS)
        return;
    size_t index = worker->trace_count;
    if (clock_gettime(CLOCK_MONOTONIC, &worker->trace[index].time) != 0) {
        fail(worker->run, worker->endpoint->role, "trace clock", -errno);
        return;
    }
    worker->trace[index].operation = operation;
    worker->trace[index].result = result;
    ++worker->trace_count;
}

static int wait_ready(struct worker *worker)
{
    int result = snd_pcm_wait(worker->endpoint->pcm, 50);
    trace(worker, "wait", result);
    if (result < 0) {
        fail(worker->run, worker->endpoint->role, "wait", result);
        return -1;
    }
    return 0;
}

static void *play(void *arg)
{
    struct worker *worker = arg;
    struct run *run = worker->run;
    int16_t samples[BLOCK_FRAMES * 2];
    for (size_t i = 0; i < BLOCK_FRAMES; ++i) {
        samples[i * 2] = worker->left;
        samples[i * 2 + 1] = worker->right;
    }
    while (!atomic_load(&run->started) && !atomic_load(&run->failed)) {
        struct timespec delay = {0, 1000000};
        nanosleep(&delay, NULL);
    }
    while (!atomic_load(&run->failed) && atomic_load(&run->finished) < 2 && !expired(run)) {
        snd_pcm_sframes_t frames;
        if (worker->endpoint->access == SND_PCM_ACCESS_MMAP_INTERLEAVED)
            frames = snd_pcm_mmap_writei(worker->endpoint->pcm, samples, BLOCK_FRAMES);
        else
            frames = snd_pcm_writei(worker->endpoint->pcm, samples, BLOCK_FRAMES);
        trace(worker, "write", frames);
        if (frames == -EAGAIN || frames == 0) {
            if (wait_ready(worker) < 0)
                break;
        } else if (frames < 0) {
            fail(run, worker->endpoint->role, "write", (int)frames);
            break;
        } else {
            atomic_fetch_add(&run->written[worker->cable], (unsigned long)frames);
        }
    }
    return NULL;
}

static void *capture(void *arg)
{
    struct worker *worker = arg;
    struct run *run = worker->run;
    int16_t samples[BLOCK_FRAMES * 2];
    int silent = worker->left == 0 && worker->right == 0;
    int aligned = 0;
    while (!atomic_load(&run->started) && !atomic_load(&run->failed)) {
        struct timespec delay = {0, 1000000};
        nanosleep(&delay, NULL);
    }
    while (!atomic_load(&run->failed) && worker->frames < CAPTURE_FRAMES && !expired(run)) {
        snd_pcm_sframes_t frames = snd_pcm_readi(worker->endpoint->pcm, samples, BLOCK_FRAMES);
        trace(worker, "read", frames);
        if (frames == -EAGAIN || frames == 0) {
            if (wait_ready(worker) < 0)
                break;
            continue;
        }
        if (frames < 0) {
            fail(run, worker->endpoint->role, "read", (int)frames);
            break;
        }
        for (snd_pcm_sframes_t i = 0; i < frames && worker->frames < CAPTURE_FRAMES; ++i) {
            int16_t left = samples[i * 2];
            int16_t right = samples[i * 2 + 1];
            if (silent) {
                if (left != 0 || right != 0) {
                    if (atomic_exchange(&run->failed, 1) == 0)
                        fprintf(stderr, "%s: expected silence, got %d,%d\n", worker->endpoint->role, left, right);
                    break;
                }
                if (atomic_load(&run->written[0]) < 512 || atomic_load(&run->written[1]) < 512 ||
                    !atomic_load(&run->marker_seen[1 - worker->cable]))
                    continue;
            } else if (!aligned && left == 0 && right == 0) {
                continue;
            }
            if (left != worker->left || right != worker->right) {
                if (atomic_exchange(&run->failed, 1) == 0)
                    fprintf(stderr, "%s: expected %d,%d, got %d,%d at frame %zu\n",
                            worker->endpoint->role, worker->left, worker->right, left, right, worker->frames);
                break;
            }
            aligned = 1;
            if (!silent)
                atomic_store(&run->marker_seen[worker->cable], 1);
            worker->captured[worker->frames * 2] = left;
            worker->captured[worker->frames * 2 + 1] = right;
            ++worker->frames;
        }
    }
    if (worker->frames == CAPTURE_FRAMES)
        atomic_fetch_add(&run->finished, 1);
    return NULL;
}

static int check_rate_and_period(struct endpoint *endpoint)
{
    snd_pcm_hw_params_t *hw;
    unsigned int rate;
    snd_pcm_uframes_t period;
    int direction;
    int error;
    snd_pcm_hw_params_alloca(&hw);
    if ((error = snd_pcm_hw_params_current(endpoint->pcm, hw)) < 0 ||
        (error = snd_pcm_hw_params_get_rate(hw, &rate, &direction)) < 0 ||
        (error = snd_pcm_hw_params_get_period_size(hw, &period, &direction)) < 0) {
        fprintf(stderr, "%s: get parameters: %s\n", endpoint->role, snd_strerror(error));
        return -1;
    }
    if (rate != 48000 || period != BLOCK_FRAMES) {
        fprintf(stderr, "%s: streaming requires rate=48000 period=128, got %u/%lu\n",
                endpoint->role, rate, (unsigned long)period);
        return -1;
    }
    return 0;
}

int main(int argc, char **argv)
{
    if (argc != 6 && argc != 7) {
        fprintf(stderr, "usage: %s FEEDER CLIENT_CAPTURE CLIENT_PLAYBACK RECORDER PHASE [CLOCK]\n", argv[0]);
        return 2;
    }
    int16_t patterns[2][2];
    if (strcmp(argv[5], "markers") == 0) {
        patterns[0][0] = 16383; patterns[0][1] = 0;
        patterns[1][0] = 0; patterns[1][1] = -8192;
    } else if (strcmp(argv[5], "swapped") == 0) {
        patterns[0][0] = 0; patterns[0][1] = 12000;
        patterns[1][0] = -12000; patterns[1][1] = 0;
    } else if (strcmp(argv[5], "silence-a") == 0) {
        patterns[0][0] = 0; patterns[0][1] = 0;
        patterns[1][0] = 0; patterns[1][1] = -8192;
    } else if (strcmp(argv[5], "silence-b") == 0) {
        patterns[0][0] = 16383; patterns[0][1] = 0;
        patterns[1][0] = 0; patterns[1][1] = 0;
    } else {
        fprintf(stderr, "unknown phase: %s\n", argv[5]);
        return 2;
    }
    struct endpoint endpoints[] = {
        {"feeder", argv[1], SND_PCM_STREAM_PLAYBACK, SND_PCM_ACCESS_RW_INTERLEAVED, 2048, NULL},
        {"client_capture", argv[2], SND_PCM_STREAM_CAPTURE, SND_PCM_ACCESS_RW_INTERLEAVED, 256, NULL},
        {"client_playback", argv[3], SND_PCM_STREAM_PLAYBACK, SND_PCM_ACCESS_MMAP_INTERLEAVED, 512, NULL},
        {"recorder", argv[4], SND_PCM_STREAM_CAPTURE, SND_PCM_ACCESS_RW_INTERLEAVED, 2048, NULL},
    };
    struct run run = {0};
    struct run clock_run = {0};
    struct endpoint clock_endpoint = {
        "clock", argc == 7 ? argv[6] : NULL, SND_PCM_STREAM_PLAYBACK,
        SND_PCM_ACCESS_RW_INTERLEAVED, 8192, NULL
    };
    struct worker clock_worker = {
        .run = &clock_run, .endpoint = &clock_endpoint, .cable = 0, .left = 0, .right = 0
    };
    pthread_t clock_thread;
    int clock_created = 0;
    unsigned long clock_before = 0;
    struct worker workers[] = {
        {.run = &run, .endpoint = &endpoints[0], .cable = 0, .left = patterns[0][0], .right = patterns[0][1]},
        {.run = &run, .endpoint = &endpoints[1], .cable = 0, .left = patterns[0][0], .right = patterns[0][1]},
        {.run = &run, .endpoint = &endpoints[2], .cable = 1, .left = patterns[1][0], .right = patterns[1][1]},
        {.run = &run, .endpoint = &endpoints[3], .cable = 1, .left = patterns[1][0], .right = patterns[1][1]},
    };
    pthread_t threads[4];
    size_t created = 0;
    int result = 0;
    if (argc == 7) {
        if (configure(&clock_endpoint) < 0 || check_rate_and_period(&clock_endpoint) < 0) {
            result = 1;
            goto cleanup;
        }
        if (clock_gettime(CLOCK_MONOTONIC, &clock_run.deadline) != 0) {
            fprintf(stderr, "clock_gettime: %s\n", strerror(errno));
            result = 1;
            goto cleanup;
        }
        clock_run.deadline.tv_sec += DEADLINE_SECONDS * 2;
        int error = pthread_create(&clock_thread, NULL, play, &clock_worker);
        if (error != 0) {
            fprintf(stderr, "clock pthread_create: %s\n", strerror(error));
            result = 1;
            goto cleanup;
        }
        clock_created = 1;
        atomic_store(&clock_run.started, 1);
        while (atomic_load(&clock_run.written[0]) < 2048 &&
               !atomic_load(&clock_run.failed) && !expired(&clock_run)) {
            struct timespec delay = {0, 1000000};
            nanosleep(&delay, NULL);
        }
        if (atomic_load(&clock_run.failed) || snd_pcm_state(clock_endpoint.pcm) != SND_PCM_STATE_RUNNING) {
            fprintf(stderr, "clock did not reach running state\n");
            result = 1;
            goto cleanup;
        }
        clock_before = atomic_load(&clock_run.written[0]);
        printf("clock_ready frames_written=%lu state=RUNNING\n", clock_before);
        fflush(stdout);
    }
    for (size_t i = 0; i < 4; ++i) {
        if (configure(&endpoints[i]) < 0 || check_rate_and_period(&endpoints[i]) < 0) {
            result = 1;
            goto cleanup;
        }
    }
    if (clock_gettime(CLOCK_MONOTONIC, &run.deadline) != 0) {
        fprintf(stderr, "clock_gettime: %s\n", strerror(errno));
        result = 1;
        goto cleanup;
    }
    run.deadline.tv_sec += DEADLINE_SECONDS;
    for (size_t i = 0; i < 4; ++i) {
        int error = pthread_create(&threads[i], NULL, i % 2 == 0 ? play : capture, &workers[i]);
        if (error != 0) {
            fprintf(stderr, "pthread_create: %s\n", strerror(error));
            atomic_store(&run.failed, 1);
            result = 1;
            break;
        }
        ++created;
    }
    atomic_store(&run.started, 1);
    for (size_t i = 0; i < created; ++i) {
        int error = pthread_join(threads[i], NULL);
        if (error != 0) {
            fprintf(stderr, "pthread_join: %s\n", strerror(error));
            result = 1;
        }
    }
    for (size_t i = 0; i < 4; ++i) {
        for (size_t j = 0; j < workers[i].trace_count; ++j) {
            printf("event endpoint=%s monotonic=%ld.%09ld operation=%s result=%ld\n",
                   workers[i].endpoint->role, (long)workers[i].trace[j].time.tv_sec,
                   workers[i].trace[j].time.tv_nsec, workers[i].trace[j].operation,
                   workers[i].trace[j].result);
        }
    }
    for (size_t i = 1; i < 4; i += 2) {
        const unsigned char *bytes = (const unsigned char *)workers[i].captured;
        printf("capture phase=%s endpoint=%s frames=%zu raw_s16_native_hex=",
               argv[5], workers[i].endpoint->role, workers[i].frames);
        for (size_t j = 0; j < workers[i].frames * 2 * sizeof(int16_t); ++j)
            printf("%02x", bytes[j]);
        putchar('\n');
    }
    printf("written phase=%s cable_a=%lu cable_b=%lu\n", argv[5],
           atomic_load(&run.written[0]), atomic_load(&run.written[1]));
    if (atomic_load(&run.failed) || atomic_load(&run.finished) != 2)
        result = 1;
cleanup:
    if (close_endpoints(endpoints, 4) != 0)
        result = 1;
    if (clock_created) {
        unsigned long clock_after = atomic_load(&clock_run.written[0]);
        snd_pcm_state_t state = snd_pcm_state(clock_endpoint.pcm);
        if (atomic_load(&clock_run.failed) || state != SND_PCM_STATE_RUNNING || clock_after <= clock_before) {
            fprintf(stderr, "clock did not remain active: state=%s before=%lu after=%lu failed=%d\n",
                    snd_pcm_state_name(state), clock_before, clock_after, atomic_load(&clock_run.failed));
            result = 1;
        }
        printf("clock_final frames_written=%lu state=%s\n", clock_after, snd_pcm_state_name(state));
        atomic_store(&clock_run.finished, 2);
        int error = pthread_join(clock_thread, NULL);
        if (error != 0) {
            fprintf(stderr, "clock pthread_join: %s\n", strerror(error));
            result = 1;
        }
        if (atomic_load(&clock_run.failed))
            result = 1;
        for (size_t i = 0; i < clock_worker.trace_count; ++i) {
            printf("event endpoint=clock monotonic=%ld.%09ld operation=%s result=%ld\n",
                   (long)clock_worker.trace[i].time.tv_sec, clock_worker.trace[i].time.tv_nsec,
                   clock_worker.trace[i].operation, clock_worker.trace[i].result);
        }
    }
    if (close_endpoints(&clock_endpoint, 1) != 0)
        result = 1;
    return result;
}
