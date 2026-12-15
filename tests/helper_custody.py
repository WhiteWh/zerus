"""Shared lifetime custody for fixtures whose CLI commands spawn detached helpers.

Only the private command receives the writer. The unchanged Unix launcher
passes it to detached helpers, including those not yet at lease admission.
No helper writes to or explicitly closes it: kernel EOF follows their exit.
"""
import os
import select
import subprocess
import time


def fixture_runner(case, hgs, *, helpers=None):
    """Wait for detached children before the case cleans its private state."""
    if os.name != 'posix':
        return subprocess.run
    if helpers is None:
        helpers = HelperCustody()
    case.addCleanup(helpers.close)
    def settle():
        try:
            if (case.state / 'listing-metadata').is_dir():
                helpers.run([str(hgs), 'listing-index', 'disable'], env=case.env,
                            capture_output=True, check=True, timeout=15)
        finally:
            helpers.wait_until(time.monotonic() + 30)
    case.addCleanup(settle)
    return helpers.run


class HelperCustody:
    """An inherited lifetime channel for this fixture's commands and helpers.

    Only the private command receives the writer. The unchanged Unix launcher
    passes it to detached helpers, including those not yet at lease admission.
    No helper writes to or explicitly closes it: kernel EOF follows their exit.
    """
    def __init__(self):
        self.reader,self.writer=os.pipe()
        self.settled=False
    def run(self,*args,**kwargs):
        if self.writer is None:
            raise RuntimeError('The fixture helper scope is already closing')
        kwargs['pass_fds']=(*kwargs.get('pass_fds',()),self.writer)
        return subprocess.run(*args,**kwargs)
    def close_writer(self):
        if self.writer is not None:
            writer,self.writer=self.writer,None
            os.close(writer)
    def wait_until(self,deadline):
        self.close_writer()
        remaining=deadline-time.monotonic()
        if remaining<=0:
            raise TimeoutError('Fixture helpers did not exit before teardown')
        readable,_,_=select.select([self.reader],[],[],remaining)
        if not readable or time.monotonic()>deadline:
            raise TimeoutError('Fixture helpers did not exit before teardown')
        if os.read(self.reader,1)!=b'':
            raise RuntimeError('The fixture helper lifetime channel is not EOF')
        self.settled=True
    def close(self):
        try:
            self.close_writer()
        finally:
            if self.reader is not None:
                reader,self.reader=self.reader,None
                os.close(reader)
