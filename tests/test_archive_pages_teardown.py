"""Fixture exit custody, including a real helper delayed before lease admission."""
import errno
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
import test_archive_pages as pages


@unittest.skipUnless(os.name=='posix','Detached archive fixture helpers are Unix-only')
class ArchiveTeardown(unittest.TestCase):
    def case(self):
        case=pages.ArchivePages();case.setUp()
        self.addCleanup(case.doCleanups)
        return case
    def remove_stand_in_root(self,case):
        # These negative controls launch no worker: their only held writer or
        # mocked error is owned here and is released before this cleanup.
        case.doCleanups()
        shutil.rmtree(case.root)
    def test_no_helper_and_missing_leases_allow_cleanup(self):
        case=self.case();case.tearDown();case.doCleanups()
        self.assertFalse(case.root.exists())
    def test_failed_disable_retains_the_root(self):
        case=self.case()
        with mock.patch.object(case,'command',return_value=subprocess.CompletedProcess([],1,'','disable refused')):
            with self.assertRaisesRegex(AssertionError,'disable refused'):case.tearDown()
        case.doCleanups();self.assertTrue(case.root.exists())
        self.remove_stand_in_root(case)
    def test_unreadable_lease_is_not_absence(self):
        case=self.case();lease=case.state/'listing-coverage-v1/certified-worker.lock'
        original=os.open
        def open_file(path,*args,**kwargs):
            if Path(path)==lease:raise PermissionError(errno.EACCES,'private fixture denial')
            return original(path,*args,**kwargs)
        with mock.patch.object(pages.os,'open',side_effect=open_file):
            with self.assertRaisesRegex(AssertionError,'certified-worker.lock is unreadable'):case.tearDown()
        case.doCleanups();self.assertTrue(case.root.exists())
        self.remove_stand_in_root(case)
    def test_a_still_held_lease_cannot_certify_cleanup(self):
        case=self.case();coverage=case.state/'listing-coverage-v1';coverage.mkdir(mode=0o700)
        fd=os.open(coverage/'certified-worker.lock',os.O_RDWR|os.O_CREAT,0o600)
        try:
            pages.fcntl.flock(fd,pages.fcntl.LOCK_EX)
            with self.assertRaisesRegex(AssertionError,'remains held after helper exit'):case.tearDown()
            case.doCleanups();self.assertTrue(case.root.exists())
        finally:os.close(fd)
        self.remove_stand_in_root(case)
    def test_custody_timeout_retains_the_root(self):
        case=self.case();held=os.dup(case.custody.writer);case.HELPER_TIMEOUT=.05
        try:
            with self.assertRaisesRegex(AssertionError,'did not exit before teardown'):case.tearDown()
            case.doCleanups();self.assertTrue(case.root.exists())
        finally:os.close(held)
        self.remove_stand_in_root(case)
    def test_lifetime_read_error_retains_the_root(self):
        case=self.case()
        with mock.patch.object(pages.select,'select',side_effect=OSError(errno.EIO,'fixture lifetime read failed')):
            with self.assertRaisesRegex(AssertionError,'fixture lifetime read failed'):case.tearDown()
        case.doCleanups();self.assertTrue(case.root.exists())
        self.remove_stand_in_root(case)
    def test_lifetime_bytes_cannot_substitute_for_eof(self):
        case=self.case();os.write(case.custody.writer,b'!')
        with self.assertRaisesRegex(AssertionError,'not EOF'):case.tearDown()
        case.doCleanups();self.assertTrue(case.root.exists())
        self.remove_stand_in_root(case)
    @unittest.skipUnless(sys.platform.startswith('linux'),'Certified listing activation is Linux-only')
    def test_a_certified_helper_paused_before_admission_cannot_outlive_cleanup(self):
        self.paused_helper('certified')
    def test_an_archive_helper_paused_before_admission_cannot_outlive_cleanup(self):
        self.paused_helper('archive')
    def paused_helper(self,kind):
        case=self.case()
        with tempfile.TemporaryDirectory(prefix='zerus-archive-barrier-') as tmp:
            library=Path(tmp)/('pause.dylib' if sys.platform=='darwin' else 'pause.so')
            compiler=shutil.which('cc');self.assertIsNotNone(compiler,'A native C compiler is required')
            subprocess.run([compiler,'-dynamiclib' if sys.platform=='darwin' else '-shared','-fPIC',
                            '-o',str(library),str(Path(__file__).parent/'fixtures/archive-pages-pre-entry.c')],check=True,timeout=20,capture_output=True)
            ready,ready_writer=os.pipe();release_reader,release=os.pipe()
            case.env.update(ZERUS_ARCHIVE_TEST_READY_FD=str(ready_writer),ZERUS_ARCHIVE_TEST_RELEASE_FD=str(release_reader))
            case.env['DYLD_INSERT_LIBRARIES' if sys.platform=='darwin' else 'LD_PRELOAD']=str(library)
            thread=None;finished=threading.Event();waiting=threading.Event();errors=[]
            try:
                if kind=='certified':
                    result=case.command([str(pages.HGS),'listing-index','enable'],env=case.env,
                                        pass_fds=(ready_writer,release_reader),capture_output=True,text=True,timeout=20)
                    self.assertEqual(result.returncode,0,result.stderr)
                else:
                    case.record(0)
                    pages.fcntl.flock(case.launch,pages.fcntl.LOCK_UN)
                    result=case.command([str(pages.HGS),'archives','--json','--bounded'],input='{}',env=case.env,
                                        pass_fds=(ready_writer,release_reader),capture_output=True,text=True,timeout=20)
                    self.assertNotEqual(result.returncode,0,'The cold reader must leave bootstrap to its real helper')
                    self.assertEqual(result.stdout,'')
                    self.assertIn('coverage is incomplete',result.stderr)
                os.close(ready_writer);ready_writer=None
                os.close(release_reader);release_reader=None
                self.assertTrue(pages.select.select([ready],[],[],10)[0],'Real helper never reached its pre-entry barrier')
                self.assertEqual(os.read(ready,1),b'R')
                self.assertFalse(pages.select.select([case.custody.reader],[],[],0)[0])
                native_select=pages.select.select
                def observe_wait(readers,writers,errors,timeout):
                    if readers==[case.custody.reader]:
                        self.assertIsNone(case.custody.writer)
                        self.assertFalse(native_select(readers,[],[],0)[0], 'Pending helper lost its lifetime writer')
                        waiting.set()
                    return native_select(readers,writers,errors,timeout)
                def teardown():
                    try:case.tearDown()
                    except BaseException as error:errors.append(error)
                    finally:finished.set()
                with mock.patch.object(pages.select,'select',side_effect=observe_wait):
                    thread=threading.Thread(target=teardown,daemon=True);thread.start()
                    self.assertTrue(waiting.wait(10),'Teardown never waited on real helper exit')
                    self.assertFalse(finished.is_set(),'Pre-entry helper was mistaken for a settled scope')
                    self.assertTrue(case.root.exists())
                    os.write(release,b'R');os.close(release);release=None
                    thread.join(35)
                self.assertFalse(thread.is_alive(),'Fixture helper exit did not settle')
                self.assertEqual(errors,[])
                self.assertTrue(case.custody.settled)
                case.doCleanups();self.assertFalse(case.root.exists())
            finally:
                # EOF on the barrier releases only this private diagnostic
                # helper, even when an assertion fails. No PID/name cleanup.
                for fd in (release,release_reader,ready_writer,ready):
                    if fd is not None:os.close(fd)
                if thread is not None:thread.join(35)


if __name__=='__main__':unittest.main()
