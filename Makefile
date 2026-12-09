.PHONY: all build test pbt-full bench-all eval clean

all: build test

build:
	cargo build --release --bins

test:
	cargo test --release

pbt-full:
	cargo test --release --features pbt-full
	./target/release/pbt_verify --txs 1000000 --threads 16 --out results/pbt_audit.json

bench-all: build
	bash scripts/reproduce_all.sh

eval:
	python3 -m eval.run_agent_eval --benchmarks locomo,longmemeval,beam --use-bge --out results/exp1_agent_eval.json

clean:
	cargo clean
	rm -rf data/*.bin results/*.json
