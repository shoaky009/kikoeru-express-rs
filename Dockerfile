# syntax=docker/dockerfile:1.7

# ==============================================================================
# Stage 1: Minimal audio-only FFmpeg + FFprobe (shared libs linked to base
#          libgnutls30t64 + zlib1g; drops ~340 MB of Debian video/GPU/X11 bloat)
# ==============================================================================
FROM debian:trixie-slim AS ffmpeg-builder
ARG FFMPEG_VERSION=7.1.6

RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    rm -f /etc/apt/apt.conf.d/docker-clean \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        libgnutls28-dev \
        pkg-config \
        xz-utils \
        zlib1g-dev \
        $([ "$(dpkg --print-architecture)" = "amd64" ] && echo nasm)

WORKDIR /build

RUN --mount=type=cache,target=/var/cache/ffmpeg-src \
    set -eux; \
    TARBALL="/var/cache/ffmpeg-src/ffmpeg-${FFMPEG_VERSION}.tar.xz"; \
    if [ ! -f "$TARBALL" ]; then \
        curl -fsSL --retry 3 "https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz" -o "${TARBALL}.tmp"; \
        mv "${TARBALL}.tmp" "$TARBALL"; \
    fi; \
    tar -xf "$TARBALL"; \
    cd "ffmpeg-${FFMPEG_VERSION}"; \
    ./configure \
        --prefix=/usr/local \
        --enable-shared \
        --disable-static \
        --disable-debug \
        --disable-doc \
        --disable-autodetect \
        --disable-everything \
        --disable-avdevice \
        --disable-swscale \
        --disable-postproc \
        --disable-hwaccels \
        --enable-ffmpeg \
        --enable-ffprobe \
        --enable-avcodec \
        --enable-avformat \
        --enable-avfilter \
        --enable-avutil \
        --enable-swresample \
        --enable-pthreads \
        --enable-network \
        --enable-gnutls \
        --enable-zlib \
        --enable-protocol=file,pipe,http,https,tls,tcp,httpproxy,crypto \
        --enable-demuxer=mp3,ogg,wav,aac,flac,matroska,mov,aiff,avi,asf,ape,wv,ac3,eac3,dts,tak,tta,caf,mpegts,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_u8 \
        --enable-parser=mpegaudio,aac,aac_latm,flac,opus,vorbis,ac3,dca,tak \
        --enable-decoder=mp3,mp3float,mp2,mp2float,mp1,mp1float,aac,aac_latm,alac,flac,opus,vorbis,wmav1,wmav2,wmapro,wmalossless,ac3,eac3,dca,ape,wavpack,tak,tta,adpcm_ms,adpcm_ima_wav,adpcm_ima_qt,pcm_s8,pcm_u8,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_f64be,pcm_alaw,pcm_mulaw \
        --enable-encoder=aac,pcm_s16le,pcm_s24le,pcm_f32le,wrapped_avframe \
        --enable-muxer=ipod,mp4,pcm_s16le,null \
        --enable-bsf=aac_adtstoasc \
        --enable-filter=ebur128,aresample,aformat,anull,anullsrc,anullsink,pan,channelmap,asetpts,afifo \
        --extra-cflags="-O2"; \
    make -j"$(nproc)"; \
    make DESTDIR=/opt/ffmpeg-stage install; \
    rm -rf \
        /opt/ffmpeg-stage/usr/local/include \
        /opt/ffmpeg-stage/usr/local/share \
        /opt/ffmpeg-stage/usr/local/lib/pkgconfig; \
    strip --strip-all /opt/ffmpeg-stage/usr/local/bin/*; \
    find /opt/ffmpeg-stage/usr/local/lib -type f -name '*.so.*' -exec strip --strip-unneeded {} +; \
    # Build-time E2E self-test covering every FFmpeg/FFprobe workflow Kikoeru uses
    export LD_LIBRARY_PATH="/opt/ffmpeg-stage/usr/local/lib"; \
    FF="/opt/ffmpeg-stage/usr/local/bin/ffmpeg"; \
    FP="/opt/ffmpeg-stage/usr/local/bin/ffprobe"; \
    dd if=/dev/zero bs=44100 count=4 2>/dev/null | "$FF" -v error -f s16le -ar 44100 -ac 2 -i pipe:0 -c:a aac -b:a 128k -f ipod -movflags frag_keyframe+empty_moov -y /tmp/test.m4a; \
    "$FP" -v error -select_streams a:0 -show_entries stream=sample_rate,channels,bit_rate,duration:format=duration,bit_rate -of json /tmp/test.m4a | grep -q '"sample_rate"'; \
    "$FF" -hide_banner -nostats -i /tmp/test.m4a -af ebur128=peak=sample+true -f null - 2>&1 | grep -q 'Integrated loudness'; \
    test "$("$FF" -v error -i /tmp/test.m4a -ac 2 -ar 44100 -f s16le - | head -c 4096 | wc -c)" -eq 4096; \
    "$FF" -protocols 2>/dev/null | grep -qw https; \
    "$FF" -protocols 2>/dev/null | grep -qw httpproxy; \
    rm -f /tmp/test.m4a; \
    rm -rf "/build/ffmpeg-${FFMPEG_VERSION}"

# ==============================================================================
# Stage 2: Build modern React + shadcn/ui + Vite frontend
# ==============================================================================
FROM node:22-alpine AS web-builder
WORKDIR /build/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm \
    npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# ==============================================================================
# Stage 3: Build Rust release binary (fat LTO + stripped)
# ==============================================================================
FROM rust:1-trixie AS rust-builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    mkdir -p src && printf 'fn main() {}\n' > src/main.rs && cargo fetch --locked && rm -rf src
COPY assets ./assets
COPY static ./static
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked \
    && cp /build/target/release/kikoeru-express-rs /usr/local/bin/kikoeru-express-rs

# ==============================================================================
# Stage 4: Ultra-minimal production runtime (Debian 13 Trixie, cold -> warm -> hot)
# ==============================================================================
FROM debian:trixie-slim

LABEL org.opencontainers.image.title="kikoeru-express-rs" \
      org.opencontainers.image.description="Rust rewrite of kikoeru-express with illustrator metadata, external HTTP scan API, native HTTPS, and modern React UI" \
      org.opencontainers.image.version="0.6.22"

ENV IS_DOCKER=true

WORKDIR /usr/src/kikoeru

# Layer 1 (coldest): latest Debian 13 security updates + minimal runtime OS packages only
# (NO curl, NO Debian ffmpeg/mesa/llvm/x11; explicitly install libgnutls30t64 & zlib1g)
# Provision optional non-root user (uid/gid 1000) for hardened `user: "1000:1000"` deployments
# while preserving default compatibility with existing NAS volumes.
RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        libgnutls30t64 \
        tini \
        tzdata \
        zlib1g \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/* /usr/share/doc/* /usr/share/man/* /usr/share/info/* \
    && groupadd --gid 1000 kikoeru \
    && useradd --uid 1000 --gid 1000 --system --home-dir /usr/src/kikoeru --shell /usr/sbin/nologin kikoeru \
    && mkdir -p /usr/src/kikoeru/sqlite /usr/src/kikoeru/config /usr/src/kikoeru/covers /usr/src/kikoeru/public \
    && chown -R 1000:1000 /usr/src/kikoeru/sqlite /usr/src/kikoeru/config /usr/src/kikoeru/covers

# Layer 2 (cold): custom audio-only FFmpeg + FFprobe (~6-8 MB) + final-image link verification
COPY --from=ffmpeg-builder /opt/ffmpeg-stage/usr/local/ /usr/local/
RUN ldconfig \
    && /usr/local/bin/ffmpeg -version >/dev/null \
    && /usr/local/bin/ffprobe -version >/dev/null \
    && ! ldd /usr/local/bin/ffmpeg /usr/local/bin/ffprobe | grep -q "not found" \
    && /usr/local/bin/ffmpeg -protocols 2>/dev/null | grep -qw https \
    && /usr/local/bin/ffmpeg -filters 2>/dev/null | grep -qw ebur128 \
    && /usr/local/bin/ffmpeg -muxers 2>/dev/null | grep -qw ipod \
    && /usr/local/bin/ffmpeg -encoders 2>/dev/null | grep -qw aac

# Layer 3 (warm): Rust backend binary (--chmod avoids OverlayFS copy-up duplication!)
COPY --from=rust-builder --chmod=0755 /usr/local/bin/kikoeru-express-rs /usr/src/kikoeru/kikoeru-express-rs

# Layer 4 (hottest): React frontend dist (~490 KB uncompressed)
COPY --from=web-builder /build/web/dist /usr/src/kikoeru/public

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/src/kikoeru/kikoeru-express-rs", "--healthcheck"]

ENTRYPOINT ["/usr/bin/tini", "--"]

VOLUME ["/usr/src/kikoeru/sqlite", "/usr/src/kikoeru/config", "/usr/src/kikoeru/covers"]
EXPOSE 8888 8443

CMD ["/usr/src/kikoeru/kikoeru-express-rs"]
