"""Run selected Arch checks with a real guest PID 1 inside the existing sandbox."""
import hashlib
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess as sp
import uuid


def executable_step(job, step):
    """Leave compilers, downloads and service containers in their original lanes."""
    if job == 'focus':
        return True
    if job == 'quick':
        return step['name'] == 'Root Rust tests'
    if job == 'client-native-linux':
        return 'Tauri' in step['name'] and 'test' in step['name'].lower()
    if job == 'relay':
        return step['name'] == 'Released HTTP and outbound connector compatibility'
    if job == 'cli':
        return (step['name'] in ('CLI Python integration', 'CLI build and Rust tests')
                or step['name'].startswith('Keyless latest '))
    return False


def hash_file(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def guest_exit(status, host_code):
    if host_code:
        return host_code
    if not status.is_file() or status.is_symlink() or status.stat().st_size > 32:
        raise RuntimeError('No confirmed guest exit')
    value = status.read_bytes().strip()
    if not re.fullmatch(rb'exit=[0-9]{1,3}', value) or int(value[5:]) > 255:
        raise RuntimeError('Invalid guest exit')
    return int(value[5:])


def resolve_release(release, base=Path('/usr/lib/modules')):
    if release == 'installed':
        found = [path.parent.name for path in base.glob('*/pkgbase')
                 if path.read_text().strip() == 'linux' and (path.parent/'vmlinuz').is_file()]
        if len(found) != 1:
            raise ValueError('Specify one installed Arch kernel release')
        release = found[0]
    if not re.fullmatch(r'[a-zA-Z0-9_.+-]+', release) or release in ('.', '..'):
        raise ValueError('Specify an installed kernel release')
    return release


def kernel_files(directory, release, online):
    source = Path('/usr/lib/modules') / release
    image = source / 'vmlinuz'
    if not image.is_file() or not image.resolve().is_relative_to(Path('/usr/lib/modules')):
        raise RuntimeError('Install the matching kernel and modules')
    shutil.copyfile(image, directory / 'vmlinuz')
    modules = []
    for name in ['9p', '9pnet_virtio'] + (['virtio_net'] if online else []):
        result = sp.check_output(['modprobe', '--set-version', release, '--show-depends', name], text=True)
        for line in result.splitlines():
            if line.startswith('builtin '):
                continue
            action, file, *_ = line.split()
            path = Path(file).resolve(strict=True)
            if action != 'insmod' or not path.is_relative_to(source) or not path.name.endswith(('.ko', '.ko.zst')):
                raise RuntimeError('Unexpected kernel module')
            if path not in modules:
                modules.append(path)
    return modules


def bootstrap(root, modules):
    for directory in 'usr/bin usr/lib etc sys proc dev mnt tmp home run var/tmp root opt'.split():
        (root / directory).mkdir(exist_ok=True, parents=True)
    for link, target in [('bin', 'usr/bin'), ('sbin', 'usr/bin'), ('lib', 'usr/lib'), ('lib64', 'usr/lib')]:
        (root / link).symlink_to(target)
    # Copy only trusted system tools needed before mounting the read-only /usr.
    for name in ('bash', 'mount', 'insmod', 'mkdir', 'echo'):
        path = Path('/usr/bin', name)
        shutil.copyfile(path, root / 'usr/bin' / name)
        (root / 'usr/bin' / name).chmod(0o755)
        deps = sp.check_output(['ldd', str(path)], text=True, env={'PATH': '/usr/bin', 'LC_ALL': 'C'})
        for lib in re.findall(r'(/\S+)\s+\(0x[0-9a-f]+\)', deps):
            shutil.copy(lib, root / 'usr/lib' / Path(lib).name)
    shutil.copyfile('/usr/bin/echo', root / 'opt/echo')
    (root / 'opt/echo').chmod(0o755)
    for i, path in enumerate(modules):
        dest = root / f'module{i}.ko'
        if path.suffix == '.zst':
            with dest.open('xb') as out:
                sp.run(['zstd', '-qdc', path], stdout=out, check=True)
        else:
            shutil.copyfile(path, dest)


def ext4(image, size_gib, source=None):
    with image.open('xb') as stream:
        stream.truncate(size_gib << 30)
    seed = ['-d', source] if source else []
    sp.run(['mke2fs', '-q', '-t', 'ext4', '-F', *seed, image], check=True)


def disk(directory, root):
    ext4(directory / 'scratch.raw', 12)
    for path in root.rglob('*'):
        if path.is_dir() and not path.is_symlink():
            path.chmod(0o755)
        elif not path.is_symlink():
            path.chmod(path.stat().st_mode | 0o444)
    paths = [str(p.relative_to(root)) for p in sorted(root.rglob('*'))]
    with (directory / 'initrd').open('xb') as out:
        sp.run(['cpio', '--quiet', '-o', '-H', 'newc', '--owner=0:0'], cwd=root,
               input=('\n'.join(paths)+'\n').encode(), stdout=out, check=True)


def command(original, directory, release, workers, online, script, step):
    """Only share the existing private mounts. Never expose the host checkout."""
    if os.getuid() != 1000 or os.getgid() != 1000:
        raise RuntimeError('The local kernel profile requires a private UID and GID 1000')
    prefix = original[:original.index('--chdir')]
    cwd = original[len(prefix)+1]
    command = original[len(prefix)+3:]
    if command[:2] != ['/usr/bin/env', '-i'] or not cwd.startswith('/mnt/workspace'):
        raise RuntimeError('Unknown private runner command')
    root = directory / 'root'
    root.mkdir()
    release = resolve_release(release)
    mods = kernel_files(directory, release, online)
    bootstrap(root, mods)
    user = ':'.join(('test', 'x', '1000', '1000', 'test', '/home/test', '/bin/bash'))
    (root/'etc/passwd').write_text('root:x:0:0:root:/root:/bin/bash\n' + user + '\n')
    (root/'etc/group').write_text('root:x:0:\ntest:x:1000:\n')
    (root/'etc/hosts').write_text('127.0.0.1 localhost local-ci\n::1 localhost\n')
    (root/'etc/machine-id').write_text(uuid.uuid4().hex+'\n')
    (root/'etc/resolv.conf').write_text('nameserver 10.0.2.3\n' if online else '')
    if online:
        (root/'etc/ssl/certs').mkdir(parents=True)
        shutil.copyfile('/etc/ssl/certs/ca-certificates.crt', root/'etc/ssl/certs/ca-certificates.crt')
        (root/'etc/ssl/cert.pem').symlink_to('certs/ca-certificates.crt')
    shutil.copyfile(script, root/'mnt/step.sh')
    status = directory/'status'
    status.touch(exist_ok=False)
    args = ['/usr/bin/qemu-system-x86_64', '-accel', 'kvm', '-cpu', 'host', '-smp', str(workers),
            '-m', '12288', '-display', 'none', '-no-user-config', '-nodefaults', '-no-reboot',
            '-serial', 'stdio', '-serial', 'file:/vm/status', '-monitor', 'none',
            '-kernel', '/vm/vmlinuz', '-initrd', '/vm/initrd',
            '-append', 'console=ttyS0 loglevel=3 panic=2 rdinit=/init',
            '-drive', 'file=/vm/scratch.raw,format=raw,if=virtio',
            '-nic', 'user,model=virtio-net-pci,ipv6=off' if online else 'none']
    init = ['#!/bin/bash', 'set -eu', 'export PATH=/usr/bin', 'umask 022',
            'mount -t proc proc /proc', 'mount -t sysfs sys /sys', 'mount -t devtmpfs dev /dev',
            "trap 'echo o >/proc/sysrq-trigger; while :; do :; done' EXIT", 'exec >/dev/ttyS0 2>&1',
            *[f'insmod /module{i}.ko' for i in range(len(mods))]]
    shares = []
    for i, flag in enumerate(prefix):
        if flag not in ('--ro-bind', '--bind'):
            continue
        path = prefix[i+2]
        if path in ('/sys', '/etc', '/etc/resolv.conf', '/mnt/step.sh'):
            continue
        if not path.startswith('/') or ',' in path or '..' in Path(path).parts:
            raise RuntimeError('Unexpected guest mount')
        tag = 'share' + str(len(shares))
        readonly = flag == '--ro-bind'
        # A Git inventory of the whole source over 9p can exhaust the native
        # seed verifier's ten seconds. Give it a real private ext4 checkout.
        # Share only artifacts and the separately mounted build directory.
        if path == '/mnt/workspace' and step['name'].startswith('Keyless latest Codex'):
            source = Path(prefix[i+1])
            if source.is_symlink() or not (source/'.git').is_dir():
                raise RuntimeError('Expected a private checkout')
            artifacts = source/'artifacts'
            artifacts.mkdir(exist_ok=True)
            if artifacts.is_symlink() or not artifacts.is_dir():
                raise RuntimeError('Invalid native artifact directory')
            ext4(directory/'source.raw', 2, source)
            args += ['-drive', 'file=/vm/source.raw,format=raw,if=virtio']
            init += ['mkdir /mnt/workspace', 'mount -t ext4 -o nodev,nosuid /dev/vdb /mnt/workspace',
                     'chown 1000:1000 /mnt/workspace', 'rmdir /mnt/workspace/lost+found']
            shares.append(path)
            path += '/artifacts'
            step['source_disk'] = 'ext4'
        if path != '/usr':
            init.append('mkdir -p ' + shlex.quote(path))
        args += ['-virtfs', f'local,path={path},security_model=none,mount_tag={tag},multidevs=remap'
                 + (',readonly=on' if readonly else '')]
        cache = 'loose' if readonly else 'mmap'
        opts = f'trans=virtio,version=9p2000.L,msize=1048576,cache={cache},nodev,nosuid'
        init.append(f'mount -t 9p -o {opts}{",ro" if readonly else ""} {tag} ' + shlex.quote(path))
        shares.append(path)
    if not shares or shares[0] != '/usr' or '/mnt/workspace' not in shares:
        raise RuntimeError('Missing source or system tools')
    # The outer namespace maps host root to nobody. Use a guest-owned /bin
    # and a real executable in that directory for the packaged connector.
    init += ['rm /bin', 'mkdir /bin', 'ln -s /usr/bin/* /bin/', 'mv -fT /opt/echo /bin/echo',
             'mount -t ext4 /dev/vda /tmp',
             'mkdir -p /dev/pts /dev/shm /run/dbus', 'mount -t devpts devpts /dev/pts',
             'chmod 1777 /tmp /var/tmp /dev/shm', 'ln -s /mnt/workspace/target /mnt/build',
             'ln -s /proc/self/fd /dev/fd', 'ln -s fd/0 /dev/stdin', 'ln -s fd/1 /dev/stdout',
             'ln -s fd/2 /dev/stderr', 'hostname local-ci', 'ip link set lo up',
             'test "$(uname -r)" = ' + shlex.quote(release)]
    if online:
        init += ['ip link set eth0 up', 'ip addr add 10.0.2.15/24 dev eth0', 'ip route add default via 10.0.2.2']
    init += ['cd ' + shlex.quote(cwd), 'result=0',
             'setpriv --reuid=1000 --regid=1000 --clear-groups --no-new-privs '
             + shlex.join(command) + ' </dev/null || result=$?',
             'sync', 'echo "exit=$result" >/dev/ttyS1']
    (root/'init').write_text('\n'.join(init)+'\n')
    (root/'init').chmod(0o755)
    disk(directory, root)
    step['kernel'] = dict(release=release, sha256=hash_file(directory/'vmlinuz'),
                          initrd_sha256=hash_file(directory/'initrd'))
    return prefix + ['--dev-bind', '/dev/kvm', '/dev/kvm', '--bind', str(directory), '/vm', '--', *args]
