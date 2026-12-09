"""Language-independent GS-CFG typestate refactoring analyzer."""

from .ir import Program
from .quotient import QuotientResult, analyze_program
from .rust_lower import lower_rust_file, lower_rust_source

__all__ = [
    "Program",
    "QuotientResult",
    "analyze_program",
    "lower_rust_file",
    "lower_rust_source",
]
