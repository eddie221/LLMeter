import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import setup_mlx


class SetupMlxTests(unittest.TestCase):
    def test_non_mac_skips_without_touching_files_or_running_python(self):
        with patch.object(setup_mlx.sys, 'platform', 'linux'), \
             patch.object(setup_mlx.venv, 'EnvBuilder') as builder, \
             patch.object(setup_mlx.subprocess, 'run') as run:
            setup_mlx.prepare('/not-created/mlx')
            builder.assert_not_called()
            run.assert_not_called()

    def test_intel_mac_skips(self):
        with patch.object(setup_mlx.sys, 'platform', 'darwin'), \
             patch.object(setup_mlx.platform, 'machine', return_value='x86_64'), \
             patch.object(setup_mlx.subprocess, 'run') as run:
            setup_mlx.prepare('/not-created/mlx')
            run.assert_not_called()

    @unittest.skipUnless(importlib.util.find_spec('fcntl'), 'requires file locking')
    def test_missing_package_installs_then_validates_existing_venv(self):
        with tempfile.TemporaryDirectory() as folder:
            env = Path(folder) / 'mlx'
            (env / 'bin').mkdir(parents=True)
            (env / 'bin/python').touch()
            with patch.object(setup_mlx, 'supports_mlx', return_value=True), \
                 patch.object(setup_mlx, 'run_python') as run_python, \
                 patch.object(setup_mlx.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)), \
                 patch.object(setup_mlx.venv, 'EnvBuilder') as builder:
                setup_mlx.prepare(env)
                builder.assert_not_called()
                self.assertEqual(run_python.call_count, 4)
                self.assertEqual(run_python.call_args_list[1].args[-2:], ('--upgrade', 'pip'))
                self.assertIn(f'jundot/omlx@v{setup_mlx.OMLX_VERSION}', run_python.call_args_list[2].args[-1])
                self.assertIn('import omlx.server', run_python.call_args_list[3].args[-1])

    def test_installed_check_tells_missing_from_installed(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(setup_mlx, 'supports_mlx', return_value=True), \
             patch.object(setup_mlx, 'run_python') as run_python:
            env = Path(folder) / 'mlx'
            (env / 'bin').mkdir(parents=True)
            (env / 'bin/python').symlink_to(sys.executable)
            for check, calls in (("ok = True", 2), ("ok = False", 4), ("import not_a_module; ok = True", 4)):
                run_python.reset_mock()
                with patch.dict(setup_mlx.RUNTIMES, {'x': ('pkg', check, 'import x')}):
                    setup_mlx.prepare(env, 'x')
                self.assertEqual(run_python.call_count, calls, check)

    @unittest.skipUnless(importlib.util.find_spec('fcntl'), 'requires file locking')
    def test_missing_git_stops_the_omlx_install_with_a_clear_message(self):
        with tempfile.TemporaryDirectory() as folder:
            env = Path(folder) / 'mlx'
            (env / 'bin').mkdir(parents=True)
            (env / 'bin/python').touch()
            git_missing = subprocess.CalledProcessError(1, 'git')
            with patch.object(setup_mlx, 'supports_mlx', return_value=True), \
                 patch.object(setup_mlx, 'run_python') as run_python, \
                 patch.object(setup_mlx.subprocess, 'run', side_effect=[subprocess.CompletedProcess([], 1), git_missing]):
                with self.assertRaisesRegex(RuntimeError, 'Command Line Tools'):
                    setup_mlx.prepare(env)
                self.assertEqual(run_python.call_count, 1)  # no pip

    @unittest.skipUnless(importlib.util.find_spec('fcntl'), 'requires file locking')
    def test_embedding_runtime_updates_pip_then_installs_mlx_vlm(self):
        with tempfile.TemporaryDirectory() as folder:
            env = Path(folder) / 'mlx'
            (env / 'bin').mkdir(parents=True)
            (env / 'bin/python').touch()
            with patch.object(setup_mlx, 'supports_mlx', return_value=True), \
                 patch.object(setup_mlx, 'run_python') as run_python, \
                 patch.object(setup_mlx.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)):
                setup_mlx.prepare(env, 'mlx-vlm')
                self.assertEqual(run_python.call_args_list[1].args[-2:], ('--upgrade', 'pip'))
                self.assertEqual(run_python.call_args_list[2].args[-1], 'mlx-vlm>=0.8.5')
                self.assertIn('mlx_vlm.embedding_loader', run_python.call_args_list[3].args[-1])

    @unittest.skipUnless(importlib.util.find_spec('fcntl'), 'requires file locking')
    def test_installed_package_is_checked_without_pip(self):
        with tempfile.TemporaryDirectory() as folder:
            env = Path(folder) / 'mlx'
            (env / 'bin').mkdir(parents=True)
            (env / 'bin/python').touch()
            with patch.object(setup_mlx, 'supports_mlx', return_value=True), \
                 patch.object(setup_mlx, 'run_python') as run_python, \
                 patch.object(setup_mlx.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)):
                setup_mlx.prepare(env)
                self.assertEqual(run_python.call_count, 2)
                self.assertFalse(any('pip' in call.args for call in run_python.call_args_list))

    @unittest.skipUnless(importlib.util.find_spec('fcntl'), 'requires file locking')
    def test_missing_environment_uses_venv_and_install_failure_propagates(self):
        with tempfile.TemporaryDirectory() as folder:
            env = Path(folder) / 'mlx'
            with patch.object(setup_mlx, 'supports_mlx', return_value=True), \
                 patch.object(setup_mlx.venv, 'EnvBuilder') as builder, \
                 patch.object(setup_mlx, 'run_python', side_effect=[None, subprocess.CalledProcessError(1, 'pip')]), \
                 patch.object(setup_mlx.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)):
                with self.assertRaises(subprocess.CalledProcessError):
                    setup_mlx.prepare(env)
                builder.assert_called_once_with(with_pip=True)
                builder.return_value.create.assert_called_once_with(env)


if __name__ == '__main__':
    unittest.main()
