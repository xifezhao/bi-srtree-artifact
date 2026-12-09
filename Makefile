.PHONY: all build test pbt-full bench-all eval-llm smoke validate clean

all: build test

build:
	cargo build --release --bins --features rocksdb-backend

test:
	cargo test --release

pbt-full: build
	cargo test --release --features pbt-full
	./target/release/pbt_verify --txs 1000000 --threads 64 --seed 42 --out results/pbt_audit.json

bench-all: build
	bash scripts/reproduce_all.sh --skip-llm

eval-llm:
	python3 -m eval.run_llm_e2e_eval --entities 25 --seed 42 --late-ratio 0.25 --verify-judge-hash eval/judge.sha256 --out results/exp1_agent_eval.json

smoke:
	python3 -m eval.run_agent_eval --entities 25 --seed 42 --out results/exp1_retrieval_smoke.json

validate:
	python3 scripts/validate_results.py results/ --check-claims

# Preserves archived results/*.json; removes only build artifacts and temporary data
clean:
	cargo clean
	rm -rf data/*.bin
