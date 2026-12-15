"""Use the standalone tools/gate from the checkout's other commands."""
import importlib.machinery
import importlib.util
from pathlib import Path


def load_gate(root=Path(__file__).resolve().parents[2]):
    """The gate owns the pinned tools, display packages and test environment."""
    loader = importlib.machinery.SourceFileLoader('romacs_gate', str(root / 'tools/gate'))
    gate = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    loader.exec_module(gate)
    return gate
