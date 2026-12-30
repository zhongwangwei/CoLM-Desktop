#!/usr/bin/env python3
"""Exercise the vendor NetCDF vector reader with two workers in both MPI layouts."""
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

SHARE = Path(__file__).resolve().parents[2] / "vendor/CoLM202X/share"

SUPPORT = """
module MOD_DataType
end module
module MOD_Vars_Global
  integer, parameter :: nl_soil=10, maxsnl=-5, nl_lake=10, nvegwcs=4
end module
module MOD_TimeManager
contains
  integer function minutes_since_1900(a,b,c)
    integer :: a,b,c
    error stop 'unexpected time conversion'
  end function
end module
module MOD_Block
  type block_type
    integer, allocatable :: pio(:,:)
  end type
  type(block_type) :: gblock
contains
  subroutine get_filename_block(name,i,j,out)
    character(*) :: name,out
    integer :: i,j
    write(out,'(a,i0,a)') trim(name),i,'.nc'
  end subroutine
end module
module MOD_Pixelset
#ifdef FLAT_SPMD
  integer, parameter :: first_worker=0
#else
  integer, parameter :: first_worker=1
#endif
  type vector
    integer :: vlen(2,1), vstt(2,1), vend(2,1)
    integer :: vcnt(0:first_worker+1,2,1), vdsp(0:first_worker+1,2,1)
  end type
  type pixelset_type
    integer :: nset=2, nblkgrp=2, xblkgrp(2)=[1,2], yblkgrp(2)=[1,1]
    type(vector) :: vecgs
  end type
end module
"""

PROBE = """
program test
  use MOD_NetCDFVector
  use MOD_NetCDFSerial, only: ncio_create_file, ncio_define_dimension, ncio_write_serial
  use MOD_SPMD_Task
  use MOD_Pixelset
  use MOD_Block
  implicit none
  type(pixelset_type) :: p
  real(r8), allocatable :: ground(:), soil(:,:)
  character(16) :: mode, file
  integer :: i, worker, unit
  call get_command_argument(1,mode)
  call spmd_init()
  call divide_processes_into_groups(1)
  if (p_np_worker/=2) error stop 'expected two workers'
  worker=p_iam_worker
  allocate(gblock%pio(2,1))
  gblock%pio(:,1)=[0,1]
  if (p_is_master) then
    do i=1,2
      call get_filename_block('b',i,1,file)
      call ncio_create_file(file)
      call ncio_define_dimension(file,'patch',2)
      call ncio_define_dimension(file,'soil',3)
      call ncio_write_serial(file,'wrong_length',[1._r8,2._r8,3._r8],'soil')
      call ncio_write_serial(file,'t_soisno',reshape([11,12,13,21,22,23]+20._r8*(i-1),[3,2]),'soil','patch')
    enddo
    call ncio_write_serial('b1.nc','t_grnd',[280._r8,281._r8],'patch')
    if (mode=='corrupt') then
      open(newunit=unit,file='b2.nc',status='replace')
      write(unit,*) 'Not a NetCDF file'
      close(unit)
    endif
  endif
  call mpi_barrier(p_comm_glb,p_err)

  p%vecgs%vcnt=0
  p%vecgs%vcnt(first_worker:,:,:)=1
  if (mode=='empty') then
    ! Each flat owner sends its entire block to the other worker.
    p%vecgs%vcnt(first_worker:,:,1)=reshape([0,2,2,0],[2,2])
  endif
  p%vecgs%vdsp=0
  p%vecgs%vdsp(first_worker+1,:,:)=p%vecgs%vcnt(first_worker,:,:)
  p%vecgs%vlen=2
  if (p_is_worker) p%vecgs%vlen=p%vecgs%vcnt(first_worker+worker,:,:)
  p%vecgs%vstt(:,1)=[1,1+p%vecgs%vlen(1,1)]
  p%vecgs%vend=p%vecgs%vstt+p%vecgs%vlen-1

  select case(mode)
  case('optional_file')
    call ncio_read_vector('ParaOpt/test_baseflow','scale_baseflow',p,ground,defval=1._r8)
    call ncio_read_vector('soil/lake_soilc','lake_soilc_patches',3,p,soil,defval=0._r8)
    if (p_is_worker) then
      if (any(ground/=[1._r8,1._r8])) error stop 'missing baseflow default'
      if (any(shape(soil)/=[3,2]).or.any(soil/=0._r8)) error stop 'missing lake soil default'
    endif
  case('required_file')
    call ncio_read_vector('absent','t_grnd',p,ground)
  case('missing')
    call ncio_read_vector('b','t_grnd',p,ground)
  case('corrupt')
    call ncio_read_vector('b','t_grnd',p,ground,-99._r8)
  case('rank')
    call ncio_read_vector('b','t_soisno',p,ground)
  case('length')
    call ncio_read_vector('b','wrong_length',p,ground,-99._r8)
  case('layers')
    call ncio_read_vector('b','t_soisno',2,p,soil,known_present=.true.)
  case('valid','empty','known')
    if (mode=='known') then
      call ncio_read_vector('b','t_grnd',p,ground,-99._r8,known_present=.true.)
    else
      call ncio_read_vector('b','t_grnd',p,ground,-99._r8)
    endif
    call ncio_read_vector('b','t_soisno',3,p,soil)
    if (p_is_worker) then
      if (mode/='empty') then
        if (any(ground/=[280._r8+worker,-99._r8])) error stop 'partial default'
        if (any(soil/=reshape([11,12,13,31,32,33]+10*worker,[3,2]))) error stop 'wrong patch'
      else
        if (worker==0.and.any(ground/=-99._r8)) error stop 'empty default'
        if (worker==1.and.any(ground/=[280,281])) error stop 'empty scatter'
        if (any(soil/=reshape([31,32,33,41,42,43]-20*worker,[3,2]))) error stop 'empty patch'
      endif
    endif
  case default
    error stop 'unknown test case'
  end select
  call spmd_exit()
end program
"""


def main():
    nf = os.environ.get("NF_CONFIG", "nf-config")
    # Keep the prefix symlink so Homebrew's nf-config and nc-config stay paired.
    bindir = Path(shutil.which(nf) or nf).parent
    nc = os.environ.get("NC_CONFIG") or shutil.which("nc-config", path=str(bindir)) or "nc-config"
    flags = shlex.split(subprocess.check_output([nf, "--fflags"], text=True))
    libs = shlex.split(subprocess.check_output([nf, "--flibs"], text=True))
    libs += shlex.split(subprocess.check_output([nc, "--libs"], text=True))
    version = subprocess.run(["mpifort", "--showme:version"], capture_output=True, text=True, timeout=10)
    mpi = ["mpiexec"]
    if "Open MPI" in (version.stdout + version.stderr):
        mpi.append("--oversubscribe")
    with tempfile.TemporaryDirectory(prefix="colm-vector-") as temp:
        work = Path(temp)
        (work / "support.F90").write_text(SUPPORT)
        (work / "probe.F90").write_text(PROBE)
        (work / "define.h").write_text("#define USEMPI\n")
        for layout, ranks in [("flat", 2), ("grouped", 4)]:
            exe = work / (layout + (".exe" if os.name == "nt" else ""))
            defines = ["-DFLAT_SPMD"] if layout == "flat" else []
            subprocess.run([
                "mpifort", "-cpp", "-fcheck=all", "-ffree-line-length-none", "-I.", *defines, *flags,
                SHARE / "MOD_Precision.F90", SHARE / "MOD_SPMD_Task.F90", "support.F90",
                SHARE / "MOD_NetCDFSerial.F90", SHARE / "MOD_NetCDFVector.F90", "probe.F90",
                *libs, "-o", exe,
            ], cwd=work, check=True, timeout=60)
            for mode, error in [
                ("optional_file", ""), ("required_file", "t_grnd"),
                ("valid", ""), ("empty", ""), ("known", ""),
                ("missing", "t_grnd"), ("corrupt", "b2.nc"),
                ("length", "wrong_length"), ("layers", "t_soisno"), ("rank", "t_soisno"),
            ]:
                result = subprocess.run([*mpi, "-n", str(ranks), exe, mode], cwd=work,
                                        capture_output=True, text=True, timeout=30)
                log = result.stdout + result.stderr
                if error:
                    assert result.returncode and error in log and ".nc" in log, (layout, mode, log)
                else:
                    assert result.returncode == 0, (layout, mode, log)
            print(f"PASS: {layout} vector reads, empty receivers, defaults, missing fields, bad files and shapes")


if __name__ == "__main__":
    main()
