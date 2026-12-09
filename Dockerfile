FROM rust:1.82-bookworm

RUN apt-get update && apt-get install -y --no-install-recommends \
    python3 python3-pip python3-venv git ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /workspace
COPY . /workspace

RUN python3 -m pip install --no-cache-dir --break-system-packages -r requirements.txt
RUN cargo build --release --bins

CMD ["bash", "scripts/reproduce_all.sh"]
