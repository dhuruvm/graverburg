# `graverburg-cli`

Unified `graverburg` command-line tool driving the full **Graverburg-1** pipeline (`demo`, `tokenize`, `pack`, `train`, `generate`, `serve`).

```bash
cargo run -p graverburg-cli -- --device flex demo --steps 20
```

Training defaults to the Nano preset. `--model-preset half-billion` selects the approximately 515M-parameter research configuration at vocabulary size 16,384; it is not frontier-capability by parameter count alone and needs substantial data and GPU resources.

The end-to-end Kaggle training pilot is documented in [notebooks/Graverburg_Kaggle_500M_Training.ipynb](../../notebooks/Graverburg_Kaggle_500M_Training.ipynb).
