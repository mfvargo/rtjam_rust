FROM debian:13

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential libasound2-dev

WORKDIR /probe
COPY pcm-common.h pcm-common.c pcm-parameters.c pcm-stream.c ./
RUN cc -std=c11 -D_POSIX_C_SOURCE=200809L -O2 -Wall -Wextra -Werror -o /usr/local/bin/pcm-parameters pcm-parameters.c pcm-common.c -lasound \
    && cc -std=c11 -D_POSIX_C_SOURCE=200809L -O2 -Wall -Wextra -Werror -pthread -o /usr/local/bin/pcm-stream pcm-stream.c pcm-common.c -lasound

USER 65534:65534
ENTRYPOINT ["/usr/local/bin/pcm-parameters"]
