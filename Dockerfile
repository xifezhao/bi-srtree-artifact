FROM rust:1.83.0-bookworm

RUN apt-get update && apt-get install -y --no-install-recommends \
    clang libclang-dev llvm-dev pkg-config build-essential \
    python3 python3-pip python3-venv git ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /workspace
COPY . /workspace

RUN python3 -m pip install --no-cache-dir --break-system-packages -r requirements.txt
RUN cargo build --release --bins --features rocksdb-backend

CMD ["bash", "scripts/reproduce_all.sh", "--skip-llm"]
