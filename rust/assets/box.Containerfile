# What a project's sessions work in when its `[box]` names no image and no file.
FROM docker.io/library/debian:trixie-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl file git jq openssh-client pkg-config \
    python3 python3-pip python3-venv ripgrep unzip xz-utils \
  && rm -rf /var/lib/apt/lists/*
