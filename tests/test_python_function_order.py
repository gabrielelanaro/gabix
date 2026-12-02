"""Run with: python3 tests/test_python_function_order.py"""
from pathlib import Path
import runpy
import sys
import textwrap
import unittest

LINT = Path(__file__).resolve().parents[1] / 'scripts/lint'
sys.path.insert(0, str(LINT))
linter = runpy.run_path(str(LINT / 'lint-python-order.py'))


class StepDownTests(unittest.TestCase):
    def test_direct_and_method_calls(self):
        self.assertEqual(pairs('''
            def helper(): pass
            async def caller(): helper()
            class C:
                def helper(self): pass
                def caller(self): self.helper()
        '''), {('caller', 'helper'), ('C.caller', 'C.helper')})

    def test_cycles_and_shadowed_parameters_are_ignored(self):
        self.assertEqual(pairs('''
            def a(): b()
            def b(): a()
            def local(a): a()
        '''), set())

    def test_nested_function_calls_are_not_attributed_to_parent(self):
        self.assertEqual(pairs('''
            def outer():
                def first(): pass
                def second(): first()
                return second()
        '''), {('outer.second', 'outer.first')})


def pairs(source):
    graph = linter['call_graph'](textwrap.dedent(source), 'fixture.py')
    return {(caller, callee) for _, _, caller, _, callee in linter['violations'](graph)}


if __name__ == '__main__':
    unittest.main()
