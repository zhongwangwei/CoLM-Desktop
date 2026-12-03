"""Small orchestration checks, without model datasets or an SSH server."""
import fcntl
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name('remote_cases.py')

# Emulate NFS silly rename: unlinking a file that is still open leaves .nfsXXXX behind.
NFS = """
import io, os, runpy, sys
handles = []
original_open, original_unlink = io.open, os.unlink
def tracked(file, *args, **kwargs):
    handle = original_open(file, *args, **kwargs)
    if not isinstance(file, int):
        handles.append((os.path.basename(os.fspath(file)), handle))
    return handle
def unlink(path, *, dir_fd=None):
    name = os.path.basename(os.fspath(path))
    if any(n == name and not h.closed for n, h in handles):
        return os.rename(path, '.nfs0001', src_dir_fd=dir_fd, dst_dir_fd=dir_fd) if dir_fd is not None else os.rename(path, os.path.join(os.path.dirname(os.fspath(path)), '.nfs0001'))
    return original_unlink(path, dir_fd=dir_fd)
io.open = tracked
os.unlink = unlink
os.remove = unlink
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name='__main__')
"""

class RemoteCreation(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.cli = self.root / 'cli'
        self.cli.write_text('''#!/usr/bin/env python3
import json, pathlib, sys
args = sys.argv[1:]
def get(k): return args[args.index(k)+1]
if args[0] == 'scan':
 print(json.dumps({'sites': [{'path': get('--dir')+'/site.nc'}]}))
elif args[0] == 'new':
 out = pathlib.Path(get('--out'))
 if '--mode' in args and get('--mode') == 'interrupt-output-once':
  # Real `new` creates its output directory before completing configuration.
  (out/'out').mkdir(exist_ok=True)
  sentinel = pathlib.Path(sys.argv[0]).with_name('interrupted-once')
  if not sentinel.exists():
   import os, signal
   sentinel.write_text('interrupted after mkdir')
   os.kill(os.getppid(), signal.SIGKILL)
   sys.exit(0)
 if get('--site') == 'fail': raise RuntimeError('bad station')
 (out/'case.nml').write_text("&nl_colm\\n DEF_file_site = '/data/site.nc'\\n DEF_forcing = '"+str(out/"forcing.nml")+"'\\n/\\n")
 (out/'forcing.nml').write_text("&forcing\\n path = '/data/met'\\n/\\n")
''')
        with self.cli.open('a') as stream:
            stream.write("\nif args[0] == 'new':\n external=pathlib.Path(get('--site')+'.nml')\n if external.is_file():\n  with (out/'case.nml').open('a') as f: f.write(\"&extra\\n ref = '\"+str(external).replace(\"'\",\"''\")+\"'\\n/\\n\")\n")
        with self.cli.open('a') as stream:
            stream.write("""
if args[0] == 'new' and '--mode' in args and get('--mode') == 'urban':
 for root, name in (('rawdata', 'NCAR_urban_properties.nc'), ('runtime', 'LUCY_rawdata.nc')):
  if '--' + root not in args:
   target = out/root/'urban'/name
   target.parent.mkdir(parents=True, exist_ok=True)
   target.write_bytes(b'generated urban data')
""")
        self.cli.chmod(0o700)

    def tearDown(self): self.tmp.cleanup()

    def run_action(self, action, request, success=True, fail_replace=False, nfs=False):
        if action == 'create': request.setdefault('token', 'a' * 64)
        launcher = [sys.executable, str(SCRIPT)]
        if nfs:
            launcher = [sys.executable, '-c', NFS, str(SCRIPT)]
        if fail_replace:
            launcher = [sys.executable, '-c', "import os,runpy,sys; original=os.replace; count=[0]\ndef replace(a,b):\n count[0]+=1\n if count[0]==2: raise OSError('injected second replacement failure')\n return original(a,b)\nos.replace=replace; sys.argv=sys.argv[1:]; runpy.run_path(sys.argv[0],run_name='__main__')",str(SCRIPT)]
        p = subprocess.run(launcher + [json.dumps({'cli':str(self.cli),'action':action,'request':request})], capture_output=True, text=True)
        self.assertEqual(p.returncode == 0, success, p.stderr)
        return json.loads(p.stdout) if success else p.stderr

    def test_creation_publish_and_reuse(self):
        out = self.root/'projects'/'my case'
        req = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        result = self.run_action('create',req)
        self.assertEqual(set(result['files']), {'case.nml','forcing.nml'})
        self.assertIn('/data/site.nc', result['files']['case.nml'])
        recovered = self.run_action('create',req)
        self.assertEqual(recovered, result)
        before = {p.name: p.read_bytes() for p in out.iterdir()}
        self.run_action('create',dict(req, token='b'*64),False)
        self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, before)
        self.assertTrue((out/'case.nml').is_file())
        self.run_action('publish',{'out':str(out),'token':'wrong','files':result['files']},False)
        self.run_action('publish',{'out':str(out),'token':result['token'],'files':result['files']})
        self.assertEqual(json.loads((out/'.colm-desktop-server.json').read_text())['remote_directory'],str(out))
        self.run_action('abort',{'out':str(out),'token':result['token']},False)
        self.assertTrue(out.is_dir())

    def test_lost_publish_response_recovers_only_identical_creation(self):
        out = self.root/'published'
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        generated = self.run_action('create', request)
        publish = {'out':str(out),'token':request['token'],'files':dict(generated['files'])}
        # GUI applies fields/model binding between generation and publication.
        publish['files']['case.nml'] += '! configured locally before publication\n'
        self.run_action('publish', publish)
        before = {p.name: p.read_bytes() for p in out.iterdir()}
        self.assertEqual(self.run_action('create', request), generated)
        self.run_action('publish', publish)
        self.run_action('create', dict(request, site='/changed.nc'), False)
        self.run_action('create', dict(request, token='b'*64), False)
        self.run_action('publish', dict(publish, files={'case.nml':'changed'}), False)
        self.assertTrue(self.run_action('abort', dict(publish, incomplete_only=True))['directory_retained'])
        self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, before)
        (out/'case.nml').write_text('edited after publish')
        self.run_action('create', request, False)
        self.assertEqual((out/'case.nml').read_text(), 'edited after publish')

    def test_publication_receipt_cannot_authorize_a_copied_directory_or_symlink(self):
        out = self.root/'original'
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        generated = self.run_action('create', request)
        self.run_action('publish', {'out':str(out),'token':request['token'],'files':generated['files']})
        moved = self.root/'moved'
        out.rename(moved)
        shutil.copytree(moved, out)
        self.run_action('create', request, False)
        shutil.rmtree(out)
        moved.rename(out)
        self.assertEqual(self.run_action('create', request), generated)
        receipt = out/'.colm-desktop-publication.json'
        external = self.root/'external-receipt'
        receipt.rename(external)
        receipt.symlink_to(external)
        self.run_action('create', request, False)
        self.run_action('abort', dict(request, incomplete_only=True), False)
        self.assertTrue(receipt.is_symlink())
        self.assertEqual((out/'case.nml').read_text(), generated['files']['case.nml'])

    def test_incomplete_retry_rejects_changed_settings_with_same_token(self):
        out = self.root/'generated'
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        generated = self.run_action('create', request)
        self.run_action('create', dict(request, site='/changed.nc'), False)
        self.assertEqual(self.run_action('create', request), generated)

    def test_stale_abort_preserves_foreign_data_and_allows_corrected_retry(self):
        out = self.root/'foreign-input'
        out.mkdir()
        (out/'data.nc').write_bytes(b'keep input')
        self.run_action('abort', {'out':str(out),'token':'a'*64,'incomplete_only':True})
        self.assertEqual(list(out.iterdir()), [out/'data.nc'])
        self.run_action('create', {'out':str(out),'kind':'site','site':'/corrected.nc','token':'b'*64})
        self.assertEqual((out/'data.nc').read_bytes(), b'keep input')
        foreign = self.root/'foreign-case'
        foreign.mkdir()
        (foreign/'case.nml').write_text('foreign case')
        self.run_action('abort', {'out':str(foreign),'token':'a'*64,'incomplete_only':True})
        self.run_action('create', {'out':str(foreign),'kind':'site','site':'/corrected.nc'}, False)
        self.assertEqual(list(foreign.iterdir()), [foreign/'case.nml'])
        self.assertEqual((foreign/'case.nml').read_text(), 'foreign case')

    def test_orphan_outputs_are_not_adopted(self):
        out = self.root/'orphan'
        (out/'out').mkdir(parents=True)
        (out/'out'/'old-result.nc').write_bytes(b'old result')
        self.run_action('create', {'out':str(out),'kind':'site','site':'/data/site.nc'}, False)
        self.assertEqual(list(out.iterdir()), [out/'out'])
        self.assertEqual((out/'out'/'old-result.nc').read_bytes(), b'old result')

    def test_stale_pending_can_be_released_without_claiming_published_case(self):
        out = self.root/'published-pending'
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        generated = self.run_action('create', request)
        self.run_action('publish', dict(request, files=generated['files']))
        before = {p.name:p.read_bytes() for p in out.iterdir()}
        result = self.run_action('abort', dict(request, token='b'*64, incomplete_only=True))
        self.assertTrue(result['directory_retained'])
        error = self.run_action('create', dict(request, token='b'*64), False)
        self.assertNotIn('Traceback', error)
        self.assertIn('already published', error)
        self.assertEqual({p.name:p.read_bytes() for p in out.iterdir()}, before)

    def test_sync_invalidates_old_creation_replay_but_pending_can_be_released(self):
        out = self.root/'synced'
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        generated = self.run_action('create', request)
        self.run_action('publish', dict(request, files=generated['files']))
        current = dict(generated['files'], **{'case.nml':'new configuration'})
        self.run_action('sync', dict(request, files=current))
        before = {p.name:p.read_bytes() for p in out.iterdir()}
        error = self.run_action('create', request, False)
        self.assertIn('published configuration changed', error)
        self.assertTrue(self.run_action('abort', dict(request, incomplete_only=True))['directory_retained'])
        self.assertEqual({p.name:p.read_bytes() for p in out.iterdir()}, before)

    def test_published_receipt_takes_precedence_over_crash_marker(self):
        out = self.root/'published-crash'
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        generated = self.run_action('create', request)
        marker = out/'.colm-desktop-creation.json'
        claim = marker.read_bytes()
        self.run_action('publish', dict(request, files=generated['files']))
        # Simulate death after durable receipt replacement, before marker unlink.
        marker.write_bytes(claim)
        before = {p.name:p.read_bytes() for p in out.iterdir()}
        self.assertEqual(self.run_action('create', request), generated)
        self.assertTrue(self.run_action('abort', dict(request, incomplete_only=True))['directory_retained'])
        self.run_action('abort', request, False)
        self.assertEqual({p.name:p.read_bytes() for p in out.iterdir()}, before)

    def test_orphan_runs_are_not_adopted(self):
        out = self.root/'old-runs'
        (out/'runs'/'run-1').mkdir(parents=True)
        (out/'runs'/'run-1'/'result.nc').write_bytes(b'keep result')
        error = self.run_action('create', {'out':str(out),'kind':'site','site':'/data/site.nc'}, False)
        self.assertNotIn('Traceback', error)
        self.assertEqual(list(out.iterdir()), [out/'runs'])
        self.assertEqual((out/'runs'/'run-1'/'result.nc').read_bytes(), b'keep result')

    def test_failure_removes_only_owned_destination(self):
        out = self.root/'project'/'bad'
        keep = self.root/'project'/'input.nc'
        keep.parent.mkdir()
        keep.write_text('input')
        self.run_action('create',{'out':str(out),'kind':'site','site':'fail'},False)
        self.assertFalse(out.exists())
        self.assertEqual(keep.read_text(),'input')

    def test_abort_and_publish_path_traversal(self):
        out = self.root/'case'
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'})
        self.run_action('publish',{'out':str(out),'token':result['token'],'files':{'case.nml':'a','../outside.nml':'x'}},False)
        self.assertFalse((self.root/'outside.nml').exists())
        self.run_action('abort',{'out':str(out),'token':result['token']})
        self.assertFalse(out.exists())

    def test_missing_runtime_input_prevents_publish_and_sync_retains_owner(self):
        out = self.root/'case'
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'})
        request = {'out':str(out),'token':result['token'],'files':result['files'],'checks':[{'path':str(self.root/'absent.nc'),'directory':False}]}
        self.run_action('publish',request,False)
        self.assertTrue((out/'.colm-desktop-creation.json').is_file())
        request['checks'] = []
        self.run_action('publish',request)
        request['files']['case.nml'] = '&nl_colm\n new = 1\n/\n'
        self.run_action('sync',request)
        self.assertEqual((out/'case.nml').read_text(),request['files']['case.nml'])
        (out/'.colm-desktop-server.json').write_text('{}')
        self.run_action('sync',request,False)

    def test_interrupted_creation_resumes_and_another_token_keeps_its_files(self):
        out = self.root/'interrupted'
        out.mkdir()
        (out/'.colm-desktop-creation.json').write_text(json.dumps({'token':'a'*64}))
        (out/'partial.nc').write_text('incomplete')
        request = {'out':str(out),'kind':'site','site':'/data/site.nc','token':'a'*64}
        result = self.run_action('create',request)
        self.assertFalse((out/'partial.nc').exists())
        self.assertEqual(result['token'],'a'*64)
        self.assertEqual(self.run_action('create',request),result)
        other = self.root/'interrupted-other'
        other.mkdir()
        (other/'.colm-desktop-creation.json').write_text(json.dumps({'token':'a'*64}))
        (other/'partial.nc').write_text('incomplete')
        before = {p.name: p.read_bytes() for p in other.iterdir()}
        self.run_action('create',dict(request, out=str(other), token='b'*64),False)
        self.assertEqual({p.name: p.read_bytes() for p in other.iterdir()}, before)
        self.assertTrue((other/'partial.nc').exists())

    def test_owned_adopted_retry_preserves_unrelated_data(self):
        out = self.root/'adopted-interrupted'
        out.mkdir()
        (out/'data.nc').write_bytes(b'keep input')
        (out/'case.nml').write_text('partial case')
        (out/'forcing.nml').write_text('partial forcing')
        (out/'.colm-desktop-creation.json').write_text(json.dumps({
            'token':'a'*64, 'adopted':True, 'outputs_owned':True}))
        request = {'out':str(out),'kind':'site','site':'/data/site.nc'}
        result = self.run_action('create',request)
        self.assertEqual((out/'data.nc').read_bytes(), b'keep input')
        self.assertEqual(self.run_action('create',request), result)
        self.assertTrue(json.loads((out/'.colm-desktop-creation.json').read_text())['adopted'])

    def test_owned_empty_output_directory_resumes_after_real_cli_interruption(self):
        out = self.root/'adopted-interrupted-output'
        out.mkdir()
        (out/'data.nc').write_bytes(b'keep input')
        request = {'out':str(out),'kind':'site','site':'/data/site.nc',
                   'mode':'interrupt-output-once'}
        self.run_action('create', request, False)
        claim = json.loads((out/'.colm-desktop-creation.json').read_text())
        self.assertTrue(claim['adopted'])
        self.assertTrue(claim['outputs_owned'])
        self.assertNotIn('files', claim)
        self.assertEqual(list((out/'out').iterdir()), [])
        result = self.run_action('create', request)
        self.assertIn('case.nml', result['files'])
        self.assertEqual((out/'data.nc').read_bytes(), b'keep input')
        self.assertEqual(list((out/'out').iterdir()), [])

    def test_owned_output_directory_still_rejects_results_and_symlinks(self):
        for kind in ('nonempty', 'symlink', 'file'):
            with self.subTest(kind=kind):
                out = self.root/kind
                out.mkdir()
                target = out/'out'
                if kind == 'symlink':
                    external = self.root/'external-output'
                    external.mkdir()
                    target.symlink_to(external)
                elif kind == 'file':
                    target.write_bytes(b'keep file')
                else:
                    target.mkdir()
                    (target/'result.nc').write_bytes(b'keep result')
                marker = out/'.colm-desktop-creation.json'
                marker.write_text(json.dumps({'token':'a'*64, 'adopted':True, 'outputs_owned':True}))
                before = marker.read_bytes()
                self.run_action('create', {'out':str(out),'kind':'site','site':'/data/site.nc'}, False)
                self.assertEqual(marker.read_bytes(), before)
                self.assertFalse((out/'case.nml').exists())
                if kind == 'nonempty':
                    self.assertEqual((target/'result.nc').read_bytes(), b'keep result')
                elif kind == 'symlink':
                    self.assertTrue(target.is_symlink())
                    self.assertEqual(list(external.iterdir()), [])
                else:
                    self.assertEqual(target.read_bytes(), b'keep file')

    def test_locked_claim_cannot_be_taken_over(self):
        out = self.root/'locked'
        out.mkdir()
        marker = out/'.colm-desktop-creation.json'
        marker.write_text(json.dumps({'token':'a'*64}))
        (out/'case.nml').write_text('partial case')
        before = {p.name: p.read_bytes() for p in out.iterdir()}
        with marker.open('r+') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            for token in ('a'*64, 'b'*64):
                error = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc','token':token},False)
                self.assertIn('another case creation', error)
                self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, before)

    def test_generated_symlink_cannot_be_overwritten_on_adopted_retry(self):
        out = self.root/'adopted-link'
        out.mkdir()
        target = self.root/'input'
        target.write_bytes(b'keep input')
        (out/'forcing.nml').symlink_to(target)
        marker = out/'.colm-desktop-creation.json'
        marker.write_text(json.dumps({'token':'a'*64, 'adopted':True, 'outputs_owned':True}))
        before = marker.read_bytes()
        self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'},False)
        self.assertEqual(target.read_bytes(), b'keep input')
        self.assertEqual(marker.read_bytes(), before)
        self.assertTrue((out/'forcing.nml').is_symlink())

    def test_second_file_publish_failure_restores_every_old_file(self):
        out = self.root/'case'
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'})
        request = {'out':str(out),'token':result['token'],'files':result['files']}
        self.run_action('publish',request)
        old = dict(result['files'])
        request['files'] = {'case.nml':'new case','forcing.nml':'new forcing'}
        self.run_action('sync',request,False,fail_replace=True)
        for name, text in old.items():
            self.assertEqual((out/name).read_text(),text)
        self.assertEqual(list(out.glob('.backup-*')),[])

    def test_apostrophe_external_references_and_cycles_are_cached_once(self):
        external = self.root / "O'Brien"
        external.mkdir()
        first, second = external/'site.nc.nml', external/'second.nml'
        def nml(target): return "! don't rewrite this comment\n&extra\n ref = '" + str(target).replace("'", "''") + "'\n/\n"
        first.write_text(nml(second))
        second.write_text(nml(first))
        out = self.root/'case'
        result = self.run_action('create',{'out':str(out),'kind':'site','site':str(external/'site.nc')})
        self.assertEqual(len(result['files']),4)
        self.assertNotIn("O''Brien", ''.join(result['files'].values()))
        self.assertIn(str(out/'second.nml'),result['files']['site.nc.nml'])
        self.assertIn(str(out/'site.nc.nml'),result['files']['second.nml'])

    def test_corrected_retry_requires_absent_or_incomplete_owned_destination(self):
        out = self.root/'case'
        self.run_action('create',{'out':str(out),'kind':'site','site':'fail'},False)
        self.run_action('abort',{'out':str(out),'token':'a'*64,'incomplete_only':True})
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/corrected.nc','token':'b'*64})
        self.run_action('abort',{'out':str(out),'token':'b'*64,'incomplete_only':True},False)
        self.assertTrue((out/'case.nml').exists())
        self.assertEqual(self.run_action('create',{'out':str(out),'kind':'site','site':'/corrected.nc','token':'b'*64}),result)
        self.run_action('abort',{'out':str(out),'token':'b'*64})
        out.mkdir()
        (out/'.colm-desktop-creation.json').write_text(json.dumps({'token':'c'*64}))
        self.run_action('abort',{'out':str(out),'token':'wrong','incomplete_only':True},False)
        self.assertTrue(out.is_dir())
        self.run_action('abort',{'out':str(out),'token':'c'*64,'incomplete_only':True})
        self.assertFalse(out.exists())

    def test_failure_cleanup_on_nfs_reports_the_creation_error(self):
        out = self.root/'project'/'nfs'
        error = self.run_action('create',{'out':str(out),'kind':'site','site':'fail'},False,nfs=True)
        self.assertIn('bad station', error)
        self.assertNotIn('Directory not empty', error)
        self.assertFalse(out.exists())

    def test_empty_leftover_destination_can_be_retried_or_aborted(self):
        out = self.root/'leftover'
        out.mkdir()
        self.run_action('abort',{'out':str(out),'token':'a'*64,'incomplete_only':True})
        self.assertFalse(out.exists())
        out.mkdir()
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'})
        self.assertIn('case.nml', result['files'])

    def test_existing_folder_is_reused_and_kept_when_creation_fails(self):
        out = self.root/'existing'
        out.mkdir()
        (out/'data.nc').write_text('keep')
        self.run_action('create',{'out':str(out),'kind':'site','site':'fail'},False,nfs=True)
        self.assertEqual((out/'data.nc').read_text(),'keep')
        self.assertFalse((out/'.colm-desktop-creation.json').exists())
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'})
        self.assertEqual((out/'case.nml').read_text(),result['files']['case.nml'])
        self.assertEqual((out/'data.nc').read_text(),'keep')
        self.assertEqual(self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'}),result)
        self.run_action('abort',{'out':str(out),'token':result['token'],'incomplete_only':True},False)
        self.run_action('abort',{'out':str(out),'token':result['token']},nfs=True)
        self.assertEqual((out/'data.nc').read_text(),'keep')
        self.assertFalse((out/'.colm-desktop-creation.json').exists())

    def test_plain_file_at_the_case_path_is_preserved(self):
        out = self.root/'case-file'
        out.write_text('not a folder')
        self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'},False)
        self.assertEqual(out.read_bytes(), b'not a folder')

    def test_existing_case_and_markers_are_unchanged(self):
        for claim in (None, {'token':'b'*64}, {'token':'a'*64, 'adopted':True}):
            with self.subTest(claim=claim):
                out = self.root / ('existing-' + str(len(list(self.root.iterdir()))))
                out.mkdir()
                for name in ('case.nml', 'forcing.nml', 'site.nc', 'data.nc'):
                    (out/name).write_bytes(('old ' + name).encode())
                if claim is not None:
                    (out/'.colm-desktop-creation.json').write_text(json.dumps(claim))
                before = {p.name: p.read_bytes() for p in out.iterdir()}
                self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'},False)
                self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, before)

    def test_unowned_generated_collisions_are_preserved(self):
        for name in ('case.nml', 'forcing.nml', 'site.nc', 'mesh.nc', 'spatial-input.manifest.json', 'extra.nml', '.colm-desktop-server.json'):
            with self.subTest(name=name):
                out = self.root/name
                out.mkdir()
                (out/name).write_bytes(b'original')
                self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc'},False)
                self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, {name: b'original'})

    def test_urban_default_directories_are_not_adopted(self):
        for root, name in (('rawdata', 'NCAR_urban_properties.nc'), ('runtime', 'LUCY_rawdata.nc')):
            with self.subTest(root=root):
                out = self.root/root
                target = out/root/'urban'/name
                target.parent.mkdir(parents=True)
                target.write_bytes(b'original urban data')
                before = sorted(str(p.relative_to(out)) for p in out.rglob('*'))
                error = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc','mode':'urban'},False)
                self.assertNotIn('existing case output', error)
                self.assertEqual(target.read_bytes(), b'original urban data')
                self.assertEqual(sorted(str(p.relative_to(out)) for p in out.rglob('*')), before)

    def test_urban_default_symlinks_never_modify_external_data(self):
        for owned in (False, True):
            for relative in ('runtime', 'runtime/urban', 'runtime/urban/LUCY_rawdata.nc'):
                with self.subTest(owned=owned, relative=relative):
                    out = self.root/('case-' + str(len(list(self.root.iterdir()))))
                    target = self.root/('external-' + out.name)
                    target.mkdir()
                    external_file = target/'LUCY_rawdata.nc'
                    external_file.write_bytes(b'external data')
                    link = out/relative
                    link.parent.mkdir(parents=True)
                    link.symlink_to(external_file if relative.endswith('.nc') else target)
                    marker = out/'.colm-desktop-creation.json'
                    if owned:
                        marker.write_text(json.dumps({'token':'a'*64,'adopted':True,'outputs_owned':True}))
                    before = marker.read_bytes() if owned else None
                    self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc','mode':'urban'},False)
                    self.assertEqual(external_file.read_bytes(), b'external data')
                    self.assertEqual(list(target.iterdir()), [external_file])
                    self.assertTrue(link.is_symlink())
                    self.assertEqual(marker.read_bytes() if marker.exists() else None, before)
                    self.assertFalse((out/'case.nml').exists())

    def test_owned_urban_retry_and_explicit_inputs_preserve_unrelated_data(self):
        out = self.root/'urban-owned'
        out.mkdir()
        (out/'data.nc').write_bytes(b'keep')
        marker = out/'.colm-desktop-creation.json'
        marker.write_text(json.dumps({'token':'a'*64,'adopted':True,'outputs_owned':True}))
        target = out/'runtime'/'urban'/'LUCY_rawdata.nc'
        target.parent.mkdir(parents=True)
        target.write_bytes(b'partial')
        result = self.run_action('create',{'out':str(out),'kind':'site','site':'/data/site.nc','mode':'urban'})
        self.assertEqual(target.read_bytes(), b'generated urban data')
        self.assertEqual((out/'data.nc').read_bytes(), b'keep')
        self.assertIn('case.nml', result['files'])
        explicit = self.root/'urban-explicit'
        (explicit/'runtime').mkdir(parents=True)
        (explicit/'rawdata').mkdir()
        self.run_action('create',{'out':str(explicit),'kind':'site','site':'/data/site.nc','mode':'urban',
                                 'runtime':'/external/runtime','rawdata':'/external/rawdata'})
        self.assertEqual(list((explicit/'runtime').iterdir()), [])
        self.assertEqual(list((explicit/'rawdata').iterdir()), [])

    def test_symlink_destination_is_refused(self):
        target = self.root/'target'
        target.mkdir()
        link = self.root/'link'
        link.symlink_to(target)
        self.run_action('create',{'out':str(link),'kind':'site','site':'/data/site.nc'},False)
        self.assertEqual(list(target.iterdir()),[])

    def test_scan_keeps_server_paths(self):
        self.assertEqual(self.run_action('scan',{'dir':'/server/sites','quick':True})['sites'][0]['path'],'/server/sites/site.nc')

    def run_batch(self, action, items):
        # Assemble the program the way remote_cases.rs does: data inside the program text.
        batch = SCRIPT.with_name('remote_cases_batch.py').read_text()
        jobs = [json.dumps({'cli': str(self.cli), 'action': action, 'request': item}) for item in items]
        program = batch.replace('SCRIPT = json.loads(sys.argv[1])', 'SCRIPT = json.loads(%s)' % json.dumps(json.dumps(SCRIPT.read_text()))).replace(
            'JOBS = json.loads(sys.argv[2])', 'JOBS = json.loads(%s)' % json.dumps(json.dumps(jobs)))
        p = subprocess.run([sys.executable, '-'], input=program, capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stderr)
        return json.loads(p.stdout)['results']

    def test_batch_reports_each_item_and_keeps_failures_to_their_item(self):
        good = self.root/'project'/'A'
        bad = self.root/'project'/'B'
        items = [
            {'out': str(good), 'kind': 'site', 'site': '/data/site.nc', 'token': 'a'*64},
            {'out': str(bad), 'kind': 'site', 'site': 'fail', 'token': 'b'*64},
            {'out': str(self.root/'project'/'C'), 'kind': 'site', 'site': '/data/site.nc', 'token': 'c'*64},
        ]
        results = self.run_batch('create', items)
        self.assertEqual([('ok' in r, 'error' in r) for r in results], [(True, False), (False, True), (True, False)])
        self.assertEqual(results[0]['ok']['token'], 'a'*64)
        self.assertIn('bad station', results[1]['error'])
        self.assertFalse(bad.exists())
        published = self.run_batch('publish', [
            {'out': str(good), 'token': 'a'*64, 'files': results[0]['ok']['files']},
            {'out': str(self.root/'project'/'C'), 'token': 'wrong', 'files': results[2]['ok']['files']},
        ])
        self.assertEqual(published[0], {'ok': {'ok': True}})
        self.assertIn('ownership changed', published[1]['error'])
        self.assertTrue((good/'.colm-desktop-server.json').is_file())
        aborted = self.run_batch('abort', [{'out': str(self.root/'project'/'C'), 'token': 'c'*64}])
        self.assertEqual(aborted, [{'ok': {'ok': True}}])
        self.assertFalse((self.root/'project'/'C').exists())

    def test_publish_and_sync_allow_cdr_toml_and_flat_csv_while_rejecting_unsafe_paths(self):
        out = self.root/'projects'/'cdr-sync'
        created = self.run_action('create', {'out': str(out), 'kind': 'site', 'site': '/data/site.nc'})
        files = dict(created['files'])
        files['cdr.toml'] = '[cdr]\nenabled = false\n[erw.feedstock]\npsd_csv = "energy_farm_psd.csv"\n'
        files['energy_farm_psd.csv'] = 'diameter_um,mass_fraction\n10,1.0\n'
        self.run_action('publish', {'out': str(out), 'token': created['token'], 'files': files})
        self.assertEqual((out/'cdr.toml').read_text(), files['cdr.toml'])
        self.assertEqual((out/'energy_farm_psd.csv').read_text(), files['energy_farm_psd.csv'])

        files['cdr.toml'] = '[cdr]\nenabled = true\n[erw.feedstock]\npsd_csv = "energy_farm_psd.csv"\n'
        self.run_action('sync', {'out': str(out), 'token': created['token'], 'files': files})
        self.assertIn('enabled = true', (out/'cdr.toml').read_text())

        for bad_name in ('inputs/psd.csv', '../escape.csv', 'run.sh'):
            bad_files = dict(created['files'])
            bad_files[bad_name] = 'bad'
            self.run_action('sync', {'out': str(out), 'token': created['token'], 'files': bad_files}, success=False)

    def test_publish_and_sync_refuse_to_overwrite_unmanaged_csv(self):
        out = self.root/'projects'/'adopted-csv'
        out.mkdir(parents=True)
        (out/'psd.csv').write_text('obs_data\n')
        created = self.run_action('create', {'out': str(out), 'kind': 'site', 'site': '/data/site.nc'})

        # Attempting to publish over an unmanaged pre-existing psd.csv must be refused without data loss.
        bad_publish = dict(created['files'])
        bad_publish['psd.csv'] = 'overwritten'
        self.run_action('publish', {'out': str(out), 'token': created['token'], 'files': bad_publish}, success=False)
        self.assertEqual((out/'psd.csv').read_text(), 'obs_data\n')
        self.assertEqual([p.name for p in out.iterdir() if p.name.startswith('.backup-')], [])

        # Publishing only CoLM-owned files succeeds and leaves the unmanaged psd.csv intact.
        self.run_action('publish', {'out': str(out), 'token': created['token'], 'files': created['files']})
        self.assertEqual((out/'psd.csv').read_text(), 'obs_data\n')

        # Attempting to sync over an unmanaged CSV (either pre-existing or added externally later) fails.
        (out/'other.csv').write_text('external_obs\n')
        for unmanaged in ('psd.csv', 'other.csv'):
            bad_sync = dict(created['files'])
            bad_sync[unmanaged] = 'overwritten'
            self.run_action('sync', {'out': str(out), 'token': created['token'], 'files': bad_sync}, success=False)
        self.assertEqual((out/'psd.csv').read_text(), 'obs_data\n')
        self.assertEqual((out/'other.csv').read_text(), 'external_obs\n')

        # Syncing a brand-new CoLM-managed CSV succeeds and records ownership so subsequent syncs can update it.
        managed_sync = dict(created['files'])
        managed_sync['managed.csv'] = 'diameter_um,mass_fraction\n10,1.0\n'
        self.run_action('sync', {'out': str(out), 'token': created['token'], 'files': managed_sync})
        self.assertEqual((out/'managed.csv').read_text(), 'diameter_um,mass_fraction\n10,1.0\n')

        managed_sync['managed.csv'] = 'diameter_um,mass_fraction\n20,1.0\n'
        self.run_action('sync', {'out': str(out), 'token': created['token'], 'files': managed_sync})
        self.assertEqual((out/'managed.csv').read_text(), 'diameter_um,mass_fraction\n20,1.0\n')

    def run_action_with_injected_replace_failure(self, action, request, fail_target_name):
        payload = json.dumps({'cli': str(self.cli), 'action': action, 'request': request})
        wrapper = (
            "import os, pathlib, sys\n"
            "real_replace = os.replace\n"
            f"fail_name = {fail_target_name!r}\n"
            "def guarded_replace(src, dst):\n"
            "    if pathlib.Path(dst).name == fail_name:\n"
            "        raise OSError('injected failure on ' + fail_name)\n"
            "    return real_replace(src, dst)\n"
            "os.replace = guarded_replace\n"
            "sys.argv = [sys.argv[1], sys.argv[2]]\n"
            "exec(compile(open(sys.argv[0]).read(), sys.argv[0], 'exec'))\n"
        )
        return subprocess.run(
            [sys.executable, '-c', wrapper, str(SCRIPT), payload],
            capture_output=True,
            text=True,
        )

    def test_sync_and_publish_rollback_completely_on_manifest_io_failure_so_retry_succeeds(self):
        # 1. Sync failure while replacing .colm-desktop-managed.json must roll back all newly
        # written CSVs and config edits so retry succeeds cleanly.
        out = self.root/'projects'/'atomic-sync'
        created = self.run_action('create', {'out': str(out), 'kind': 'site', 'site': '/data/site.nc'})
        orig_files = dict(created['files'])
        orig_files['cdr.toml'] = '[cdr]\nenabled = false\n'
        self.run_action('publish', {'out': str(out), 'token': created['token'], 'files': orig_files})

        sync_files = dict(orig_files)
        sync_files['cdr.toml'] = '[cdr]\nenabled = true\n[erw.feedstock]\npsd_csv = "fresh.csv"\n'
        sync_files['fresh.csv'] = 'diameter_um,mass_fraction\n10,1.0\n'
        failed = self.run_action_with_injected_replace_failure(
            'sync',
            {'out': str(out), 'token': created['token'], 'files': sync_files},
            '.colm-desktop-managed.json',
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual((out/'cdr.toml').read_text(), '[cdr]\nenabled = false\n')
        self.assertFalse((out/'fresh.csv').exists(), 'new CSV must be rolled back when manifest replace fails')
        self.assertEqual([p.name for p in out.iterdir() if p.name.startswith(('.publish-', '.backup-'))], [])

        # Retry succeeds because fresh.csv was rolled back instead of left unmanaged on disk.
        self.run_action('sync', {'out': str(out), 'token': created['token'], 'files': sync_files})
        self.assertTrue((out/'fresh.csv').is_file())
        self.assertIn('enabled = true', (out/'cdr.toml').read_text())

        # 2. Publish failure while replacing .colm-desktop-publication.json must roll back all
        # staged files, .colm-desktop-managed.json, and .colm-desktop-server.json, preserving marker.
        pub_out = self.root/'projects'/'atomic-pub'
        pub_created = self.run_action('create', {'out': str(pub_out), 'kind': 'site', 'site': '/data/site.nc'})
        pub_files = dict(pub_created['files'])
        pub_files['cdr.toml'] = '[cdr]\nenabled = true\n[erw.feedstock]\npsd_csv = "p.csv"\n'
        pub_files['p.csv'] = 'diameter_um,mass_fraction\n15,1.0\n'
        failed_pub = self.run_action_with_injected_replace_failure(
            'publish',
            {'out': str(pub_out), 'token': pub_created['token'], 'files': pub_files},
            '.colm-desktop-publication.json',
        )
        self.assertNotEqual(failed_pub.returncode, 0)
        self.assertFalse((pub_out/'p.csv').exists())
        self.assertFalse((pub_out/'.colm-desktop-managed.json').exists())
        self.assertFalse((pub_out/'.colm-desktop-server.json').exists())
        self.assertTrue((pub_out/'.colm-desktop-creation.json').is_file())

        self.run_action('publish', {'out': str(pub_out), 'token': pub_created['token'], 'files': pub_files})
        self.assertTrue((pub_out/'p.csv').is_file())
        self.assertTrue((pub_out/'.colm-desktop-publication.json').is_file())

    def test_sync_marks_uncommitted_errors_only_when_server_is_confirmed_unchanged(self):
        out = self.root/'projects'/'sync-marker'
        created = self.run_action('create', {'out': str(out), 'kind': 'site', 'site': '/data/site.nc'})
        files = dict(created['files'])
        files['cdr.toml'] = '[cdr]\nenabled = false\n'
        self.run_action('publish', {'out': str(out), 'token': created['token'], 'files': files})

        # 1. Pre-apply validation failure emits COLM_REMOTE_SYNC_UNCOMMITTED on final stderr line
        #    (preserving it past SSH connection_hint's last-4-lines tail truncation).
        bad_payload = json.dumps({'cli': str(self.cli), 'action': 'sync', 'request': {'out': str(out), 'files': files, 'checks': [{'path': '/missing/input.nc', 'directory': False}]}})
        bad_sync = subprocess.run([sys.executable, str(SCRIPT), bad_payload], capture_output=True, text=True)
        self.assertNotEqual(bad_sync.returncode, 0)
        bad_lines = bad_sync.stderr.strip().splitlines()
        self.assertTrue(bad_lines[-1].startswith('COLM_REMOTE_SYNC_UNCOMMITTED: '), bad_sync.stderr)
        self.assertIn('COLM_REMOTE_SYNC_UNCOMMITTED', '\n'.join(bad_lines[-4:]))

        # 2. Clean rollback after manifest replace error also emits COLM_REMOTE_SYNC_UNCOMMITTED on final stderr line.
        next_files = dict(files)
        next_files['cdr.toml'] = '[cdr]\nenabled = true\n'
        rb_sync = self.run_action_with_injected_replace_failure(
            'sync',
            {'out': str(out), 'token': created['token'], 'files': next_files},
            '.colm-desktop-managed.json',
        )
        self.assertNotEqual(rb_sync.returncode, 0)
        rb_lines = rb_sync.stderr.strip().splitlines()
        self.assertTrue(rb_lines[-1].startswith('COLM_REMOTE_SYNC_UNCOMMITTED: '), rb_sync.stderr)
        self.assertIn('COLM_REMOTE_SYNC_UNCOMMITTED', '\n'.join(rb_lines[-4:]))

        # 2b. Corrupted server identity on sync also emits COLM_REMOTE_SYNC_UNCOMMITTED without traceback tail.
        owner_file = out / '.colm-desktop-server.json'
        saved_owner = owner_file.read_text()
        owner_file.write_text(json.dumps({'schema': 1, 'remote_directory': '/wrong/path'}))
        id_payload = json.dumps({'cli': str(self.cli), 'action': 'sync', 'request': {'out': str(out), 'files': next_files}})
        id_sync = subprocess.run([sys.executable, str(SCRIPT), id_payload], capture_output=True, text=True)
        owner_file.write_text(saved_owner)
        self.assertNotEqual(id_sync.returncode, 0)
        id_lines = id_sync.stderr.strip().splitlines()
        self.assertTrue(id_lines[-1].startswith('COLM_REMOTE_SYNC_UNCOMMITTED: '), id_sync.stderr)

        # 3. Normal committed sync never emits COLM_REMOTE_SYNC_UNCOMMITTED.
        ok_payload = json.dumps({'cli': str(self.cli), 'action': 'sync', 'request': {'out': str(out), 'token': created['token'], 'files': next_files}})
        ok_sync = subprocess.run([sys.executable, str(SCRIPT), ok_payload], capture_output=True, text=True)
        self.assertEqual(ok_sync.returncode, 0)
        self.assertNotIn('COLM_REMOTE_SYNC_UNCOMMITTED', ok_sync.stderr)

if __name__ == '__main__': unittest.main()
