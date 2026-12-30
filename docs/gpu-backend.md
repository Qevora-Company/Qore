# Optional CUDA model backend

The native Qore neural engine still has experimental CUDA attention/toy
model support and native CPU Qwen3 support. The optional
`benchmarks/qore_gpu.py` adapter uses real PyTorch CUDA, Hugging Face
Transformers and PEFT for larger dense causal checkpoints. It does not
pretend to execute those models using Qore's own kernels, and fails instead
of silently using CPU when CUDA is unavailable.

Install a compatible CUDA-enabled PyTorch distribution and
`transformers>=4.51,<5`, `peft>=0.15`, accelerate and safetensors.
Choose a licensed, trusted local checkpoint or an explicit Hugging Face
model with its immutable revision. The backend disables remote custom
code and requires safetensors base weights.

Input JSONL for inference: each row has a string prompt. Example:

    {"prompt":"The capital of Egypt is"}

Run batched inference with actual continuation tokens, synchronized GPU
elapsed time and peak allocated CUDA memory:

    python benchmarks/qore_gpu.py infer --model Qwen/Qwen3-0.6B --revision c1899de289a04d12100db370d81485cdf75e47ca --prompts prompts.jsonl --batch 2 --tokens 32 --report gpu-infer.json

Train LoRA adapters with separate JSONL train/validation datasets, each row
having a nonempty text string, no overlapping text between splits:

    python benchmarks/qore_gpu.py train-lora --model Qwen/Qwen3-0.6B --revision c1899de289a04d12100db370d81485cdf75e47ca --train train.jsonl --validation validation.jsonl --adapter-out adapter --batch 2 --steps 50 --context 256 --report gpu-train.json

The destination must not exist. The adapter is saved using safetensors;
a reloaded adapter is compared against in-memory held-out logits before
reporting success. The training report includes loss, actual trainable
parameters, elapsed GPU training time, and memory. Use `--adapter adapter`
on infer to test it. Small-data training is a capability smoke test, not
evidence of improved general coding quality or scalable full pretraining.
Batch size and context must fit the GPU. Multi-GPU distribution, native
GPU training, production serving, support for all architectures, and
quality/scaling evaluation remain open work.

Validation status (2026-12-30): local dataset and argument tests passed;
[the Kaggle Qwen3 CUDA/LoRA notebook](https://www.kaggle.com/code/qevora/qore-real-qwen3-gpu-lora-training)
was created, but a retry was rejected with "Maximum batch GPU session count
of 2 reached." No successful execution, trained adapter, throughput or
production-scale result for this backend has been verified yet.
