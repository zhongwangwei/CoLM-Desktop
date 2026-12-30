#include <define.h>

!----------------------------------------------------------------------------------
! !DESCRIPTION:
!
!    High-level Subroutines to read and write variables in files with netCDF format.
!
!    CoLM read and write netCDF files mainly in three ways:
!    1. Serial: read and write data by a single process;
!    2. Vector: 1) read vector data by IO and scatter from IO to workers
!               2) gather from workers to IO and write vectors by IO
!    3. Block : read blocked data by IO
!               Notice: input file is a single file.
!
!    This MODULE CONTAINS subroutines of "2. Vector".
!
!    Two implementations can be used,
!    1) "MOD_NetCDFVectorBlk.F90":
!       A vector is saved in separated files, each associated with a block.
!       READ/WRITE are fast in this way and compression can be used.
!       However, there may be too many files, especially when blocks are small.
!       CHOOSE this implementation by "#undef VectorInOneFile" in include/define.h
!    2) "MOD_NetCDFVectorOne.F90":
!       A vector is saved in one file.
!       READ/WRITE may be slow in this way.
!       CHOOSE this implementation by "#define VectorInOneFile" in include/define.h
!
!  Created by Shupeng Zhang, May 2023
!
!  Under FLAT_SPMD, each block file is read once in parallel by its owner rank
!  (gblock%pio, fallback mod(iblkgrp-1, p_np_glb)) and scattered via MPI_Scatterv.
!----------------------------------------------------------------------------------

MODULE MOD_NetCDFVector


   USE MOD_DataType
   USE MOD_Precision
   IMPLICIT NONE

#ifdef FLAT_SPMD
   type :: blk_i32_1d
      integer, allocatable :: v(:)
   end type blk_i32_1d

   type :: blk_i64_1d
      integer*8, allocatable :: v(:)
   end type blk_i64_1d

   type :: blk_i8_1d
      integer(1), allocatable :: v(:)
   end type blk_i8_1d

   type :: blk_r8_1d
      real(r8), allocatable :: v(:)
   end type blk_r8_1d

   type :: blk_r8_2d
      real(r8), allocatable :: v(:,:)
   end type blk_r8_2d

   type :: blk_r8_3d
      real(r8), allocatable :: v(:,:,:)
   end type blk_r8_3d

   type :: blk_r8_4d
      real(r8), allocatable :: v(:,:,:,:)
   end type blk_r8_4d

   type :: blk_r8_5d
      real(r8), allocatable :: v(:,:,:,:,:)
   end type blk_r8_5d

   PRIVATE :: blk_i32_1d, blk_i64_1d, blk_i8_1d
   PRIVATE :: blk_r8_1d, blk_r8_2d, blk_r8_3d, blk_r8_4d, blk_r8_5d
   PRIVATE :: flat_block_owner
#endif

   PRIVATE :: check_vector_read_dims

   ! PUBLIC subroutines

   INTERFACE ncio_read_vector
      MODULE procedure ncio_read_vector_logical_1d
      MODULE procedure ncio_read_vector_int32_1d
      MODULE procedure ncio_read_vector_int64_1d
      MODULE procedure ncio_read_vector_real8_1d
      MODULE procedure ncio_read_vector_real8_2d
      MODULE procedure ncio_read_vector_real8_3d
      MODULE procedure ncio_read_vector_real8_4d
      MODULE procedure ncio_read_vector_real8_5d
   END INTERFACE ncio_read_vector

   PUBLIC :: ncio_create_file_vector
   PUBLIC :: ncio_define_dimension_vector

   INTERFACE ncio_write_vector
      MODULE procedure ncio_write_vector_logical_1d
      MODULE procedure ncio_write_vector_int32_1d
      MODULE procedure ncio_write_vector_int32_3d
      MODULE procedure ncio_write_vector_int64_1d
      MODULE procedure ncio_write_vector_real8_1d
      MODULE procedure ncio_write_vector_real8_2d
      MODULE procedure ncio_write_vector_real8_3d
      MODULE procedure ncio_write_vector_real8_4d
      MODULE procedure ncio_write_vector_real8_5d
   END INTERFACE ncio_write_vector

CONTAINS

   !---------------------------------------------------------
   SUBROUTINE check_vector_read_dims (filename, dataname, expected_dims)

   USE MOD_NetCDFSerial, only: ncio_inquire_varsize
   USE MOD_SPMD_Task,    only: CoLM_stop
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   integer,          intent(in) :: expected_dims(:)

   integer, allocatable :: actual_dims(:)

      CALL ncio_inquire_varsize (filename, dataname, actual_dims)
      ! Fortran may evaluate both operands of .or. even for nonconformable arrays.
      IF (size(actual_dims) == size(expected_dims)) THEN
         IF (all(actual_dims == expected_dims)) RETURN
      ENDIF
      write(*,*) 'Error : NetCDF dimension mismatch for '//trim(dataname) &
         //' in '//trim(filename)
      write(*,*) '  expected dims:', expected_dims
      write(*,*) '  actual dims  :', actual_dims
      CALL CoLM_stop ()

   END SUBROUTINE check_vector_read_dims

#ifdef FLAT_SPMD
   !---------------------------------------------------------
   PURE INTEGER FUNCTION flat_block_owner (iblkgrp, iblk, jblk)

   USE MOD_SPMD_Task, only: p_np_glb
   USE MOD_Block,     only: gblock
   IMPLICIT NONE

   integer, intent(in) :: iblkgrp, iblk, jblk
   integer :: owner

      owner = -1
      IF (allocated(gblock%pio)) THEN
         IF (iblk >= 1 .and. iblk <= size(gblock%pio, 1) .and. &
             jblk >= 1 .and. jblk <= size(gblock%pio, 2)) THEN
            owner = gblock%pio(iblk, jblk)
         ENDIF
      ENDIF
      IF (owner < 0 .or. owner >= p_np_glb) THEN
         owner = mod(iblkgrp - 1, p_np_glb)
      ENDIF
      flat_block_owner = owner

   END FUNCTION flat_block_owner
#endif

   !---------------------------------------------------------
   logical FUNCTION ncio_vector_exist (filename, dataname, pixelset)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   type(pixelset_type), intent(in) :: pixelset

   ! Local variables
   integer :: iblkgrp, iblk, jblk
   character(len=256) :: fileblock
   logical :: any_data_exists

      any_data_exists = .false.

      IF (p_is_io) THEN
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

#ifdef FLAT_SPMD
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE
#endif

            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               any_data_exists = .true.
               exit
            ENDIF
         ENDDO
      ENDIF

#ifdef USEMPI
      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
#endif

      ncio_vector_exist = any_data_exists

   END FUNCTION ncio_vector_exist

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_int32_1d ( &
         filename, dataname, pixelset, rdata, defval)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   type(pixelset_type), intent(in) :: pixelset

   integer, allocatable, intent(inout) :: rdata (:)
   integer, intent(in), optional :: defval

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   integer, allocatable :: sbuff(:), rbuff(:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot
   integer :: sdummy(1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_i32_1d), allocatable :: blks(:)
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.

#ifdef FLAT_SPMD
      sdummy = 0

      IF (pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ntot))
               blks(iblkgrp)%v(:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            allocate (rbuff (max(1, vlen_me)))

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ntot))
                  blks(iblkgrp)%v(:) = 0
               ENDIF
               scnt(:) = pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_INTEGER, &
                  rbuff, vlen_me, MPI_INTEGER, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_INTEGER, &
                  rbuff, vlen_me, MPI_INTEGER, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = rbuff(1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER, &
               MPI_IN_PLACE, 0, MPI_INTEGER, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER, & ! insignificant on workers
               rbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_int32_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_int64_1d ( &
         filename, dataname, pixelset, rdata, defval)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   type(pixelset_type), intent(in) :: pixelset

   integer*8, allocatable, intent(inout) :: rdata (:)
   integer, intent(in), optional :: defval

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   integer*8, allocatable :: sbuff(:), rbuff(:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot
   integer*8 :: sdummy(1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_i64_1d), allocatable :: blks(:)
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.

#ifdef FLAT_SPMD
      sdummy = 0_8

      IF (pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ntot))
               blks(iblkgrp)%v(:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            allocate (rbuff (max(1, vlen_me)))

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ntot))
                  blks(iblkgrp)%v(:) = 0_8
               ENDIF
               scnt(:) = pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_INTEGER8, &
                  rbuff, vlen_me, MPI_INTEGER8, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_INTEGER8, &
                  rbuff, vlen_me, MPI_INTEGER8, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = rbuff(1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER8, &
               MPI_IN_PLACE, 0, MPI_INTEGER8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER8, & ! insignificant on workers
               rbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER8, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_int64_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_logical_1d (filename, dataname, pixelset, rdata, &
         defval)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   type(pixelset_type), intent(in) :: pixelset

   logical, allocatable, intent(inout) :: rdata (:)
   logical, intent(in), optional :: defval

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   integer(1), allocatable :: sbuff(:), rbuff(:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot
   integer(1) :: sdummy(1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_i8_1d), allocatable :: blks(:)
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.

#ifdef FLAT_SPMD
      sdummy = 0_1

      IF (pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ntot))
               blks(iblkgrp)%v(:) = merge(1_1, 0_1, defval)
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            allocate (rbuff (max(1, vlen_me)))

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ntot))
                  blks(iblkgrp)%v(:) = 0_1
               ENDIF
               scnt(:) = pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_INTEGER1, &
                  rbuff, vlen_me, MPI_INTEGER1, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_INTEGER1, &
                  rbuff, vlen_me, MPI_INTEGER1, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = (rbuff(1:vlen_me) == 1_1)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  IF (defval) THEN
                     sbuff(:) = 1
                  ELSE
                     sbuff(:) = 0
                  ENDIF
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER1, &
               MPI_IN_PLACE, 0, MPI_INTEGER1, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(istt:iend) = (sbuff == 1)
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER1, & ! insignificant on workers
               rbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER1, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = (rbuff == 1)
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_logical_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_real8_1d (filename, dataname, pixelset, rdata, &
         defval, known_present)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   type(pixelset_type), intent(in) :: pixelset

   real(r8), allocatable, intent(inout) :: rdata (:)
   real(r8), intent(in), optional :: defval
   logical, intent(in), optional :: known_present

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:), rbuff(:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot
   real(r8) :: sdummy(1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_r8_1d), allocatable :: blks(:)
   logical :: do_read
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.
      IF (present(known_present)) any_data_exists = known_present

#ifdef FLAT_SPMD
      sdummy = 0._r8
      do_read = .true.
      IF (present(known_present)) do_read = known_present

      IF (do_read .and. pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(known_present)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
            ELSEIF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ntot))
               blks(iblkgrp)%v(:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      ! Upstream 7d2fca93: always allreduce. Skipping it when the caller
      ! already knew the field exists left the non-IO ranks with a
      ! stale any_data_exists.
      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            allocate (rbuff (max(1, vlen_me)))

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ntot))
                  blks(iblkgrp)%v(:) = 0._r8
               ENDIF
               scnt(:) = pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_REAL8, &
                  rbuff, vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_REAL8, &
                  rbuff, vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = rbuff(1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (present(known_present)) THEN
                  IF (known_present) THEN
                     CALL check_vector_read_dims (fileblock, dataname, (/ntot_io/))
                     CALL ncio_read_serial (fileblock, dataname, sbuff)
                  ELSEIF (present(defval)) THEN
                     sbuff(:) = defval
                  ELSE
                     write(*,*) 'Error : required data '//trim(dataname) &
                        //' missing in '//trim(fileblock)
                     CALL CoLM_stop ()
                  ENDIF
               ELSEIF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               MPI_IN_PLACE, 0, MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         ! Upstream 7d2fca93: always allreduce. Skipping it when the caller
         ! already knew the field exists left the non-IO ranks with a
         ! stale any_data_exists.
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               rbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_real8_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_real8_2d ( &
         filename, dataname, ndim1, pixelset, rdata, defval, known_present)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   integer, intent(in) :: ndim1
   type(pixelset_type), intent(in) :: pixelset

   real(r8), allocatable, intent(inout) :: rdata (:,:)
   real(r8), intent(in), optional :: defval
   logical, intent(in), optional :: known_present

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:), rbuff(:,:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot, scale
   real(r8) :: sdummy(1,1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_r8_2d), allocatable :: blks(:)
   logical :: do_read
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (ndim1, pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.
      IF (present(known_present)) any_data_exists = known_present

#ifdef FLAT_SPMD
      sdummy = 0._r8
      scale = ndim1
      do_read = .true.
      IF (present(known_present)) do_read = known_present

      IF (do_read .and. pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(known_present)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
            ELSEIF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ndim1, ntot))
               blks(iblkgrp)%v(:,:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      ! Upstream 7d2fca93: always allreduce. Skipping it when the caller
      ! already knew the field exists left the non-IO ranks with a
      ! stale any_data_exists.
      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:,:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            IF (vlen_me > 0) THEN
               allocate (rbuff (ndim1, vlen_me))
            ELSE
               allocate (rbuff (1, 1))
            ENDIF

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ndim1, ntot))
                  blks(iblkgrp)%v(:,:) = 0._r8
               ENDIF
               scnt(:) = scale * pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = scale * pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,istt:iend) = rbuff(:,1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (ndim1, pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (present(known_present)) THEN
                  IF (known_present) THEN
                     CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ntot_io/))
                     CALL ncio_read_serial (fileblock, dataname, sbuff)
                  ELSEIF (present(defval)) THEN
                     sbuff(:,:) = defval
                  ELSE
                     write(*,*) 'Error : required data '//trim(dataname) &
                        //' missing in '//trim(fileblock)
                     CALL CoLM_stop ()
                  ENDIF
               ELSEIF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:,:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, ndim1 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               MPI_IN_PLACE, 0, MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(:,istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         ! Upstream 7d2fca93: always allreduce. Skipping it when the caller
         ! already knew the field exists left the non-IO ranks with a
         ! stale any_data_exists.
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (ndim1, pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1,1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               rbuff, ndim1 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_real8_2d

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_real8_3d ( &
         filename, dataname, ndim1, ndim2, pixelset, rdata, defval)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   integer, intent(in) :: ndim1, ndim2
   type(pixelset_type), intent(in) :: pixelset

   real(r8), allocatable, intent(inout) :: rdata (:,:,:)
   real(r8), intent(in), optional :: defval

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:,:), rbuff(:,:,:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot, scale
   real(r8) :: sdummy(1,1,1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_r8_3d), allocatable :: blks(:)
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (ndim1,ndim2, pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.

#ifdef FLAT_SPMD
      sdummy = 0._r8
      scale = ndim1 * ndim2

      IF (pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ndim2, ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ndim1, ndim2, ntot))
               blks(iblkgrp)%v(:,:,:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:,:,:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            IF (vlen_me > 0) THEN
               allocate (rbuff (ndim1, ndim2, vlen_me))
            ELSE
               allocate (rbuff (1, 1, 1))
            ENDIF

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ndim1, ndim2, ntot))
                  blks(iblkgrp)%v(:,:,:) = 0._r8
               ENDIF
               scnt(:) = scale * pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = scale * pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,:,istt:iend) = rbuff(:,:,1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (ndim1,ndim2, pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ndim2, ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:,:,:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, ndim1 * ndim2 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * ndim2 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               MPI_IN_PLACE, 0, MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(:,:,istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (ndim1,ndim2, pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1,1,1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               rbuff, ndim1 * ndim2 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,:,istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_real8_3d

   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_real8_4d ( &
         filename, dataname, ndim1, ndim2, ndim3, pixelset, rdata, defval)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   integer, intent(in) :: ndim1, ndim2, ndim3
   type(pixelset_type), intent(in) :: pixelset

   real(r8), allocatable, intent(inout) :: rdata (:,:,:,:)
   real(r8), intent(in), optional :: defval

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:,:,:), rbuff(:,:,:,:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot, scale
   real(r8) :: sdummy(1,1,1,1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_r8_4d), allocatable :: blks(:)
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (ndim1,ndim2,ndim3, pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.

#ifdef FLAT_SPMD
      sdummy = 0._r8
      scale = ndim1 * ndim2 * ndim3

      IF (pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ndim2, ndim3, ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ndim1, ndim2, ndim3, ntot))
               blks(iblkgrp)%v(:,:,:,:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:,:,:,:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            IF (vlen_me > 0) THEN
               allocate (rbuff (ndim1, ndim2, ndim3, vlen_me))
            ELSE
               allocate (rbuff (1, 1, 1, 1))
            ENDIF

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ndim1, ndim2, ndim3, ntot))
                  blks(iblkgrp)%v(:,:,:,:) = 0._r8
               ENDIF
               scnt(:) = scale * pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = scale * pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,:,:,istt:iend) = rbuff(:,:,:,1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (ndim1,ndim2,ndim3, pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ndim2, ndim3, ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:,:,:,:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, ndim1 * ndim2 * ndim3 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * ndim2 * ndim3 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               MPI_IN_PLACE, 0, MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(:,:,:,istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (ndim1,ndim2,ndim3, pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1,1,1,1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               rbuff, ndim1 * ndim2 * ndim3 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,:,:,istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_real8_4d


   !---------------------------------------------------------
   SUBROUTINE ncio_read_vector_real8_5d ( &
         filename, dataname, ndim1, ndim2, ndim3, ndim4, pixelset, rdata, defval)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   integer, intent(in) :: ndim1, ndim2, ndim3, ndim4
   type(pixelset_type), intent(in) :: pixelset

   real(r8), allocatable, intent(inout) :: rdata (:,:,:,:,:)
   real(r8), intent(in), optional :: defval

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:,:,:,:), rbuff(:,:,:,:,:)
   logical :: any_data_exists, any_missing
   integer :: ntot_io
#ifdef FLAT_SPMD
   integer :: owner, vlen_me, ntot, scale
   real(r8) :: sdummy(1,1,1,1,1)
   integer, allocatable :: scnt(:), sdsp(:)
   type(blk_r8_5d), allocatable :: blks(:)
#endif

      IF (p_is_worker) THEN
         IF ((pixelset%nset > 0) .and. (.not. allocated(rdata))) THEN
            allocate (rdata (ndim1,ndim2,ndim3,ndim4, pixelset%nset))
         ENDIF
      ENDIF

      any_data_exists = .false.
      any_missing = .false.

#ifdef FLAT_SPMD
      sdummy = 0._r8
      scale = ndim1 * ndim2 * ndim3 * ndim4

      IF (pixelset%nblkgrp > 0) THEN
         allocate (blks (pixelset%nblkgrp))
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            IF (flat_block_owner(iblkgrp, iblk, jblk) /= p_iam_glb) CYCLE

            ntot = sum(pixelset%vecgs%vcnt(:,iblk,jblk))
            IF (ntot <= 0) CYCLE
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
               CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ndim2, ndim3, ndim4, ntot/))
               CALL ncio_read_serial (fileblock, dataname, blks(iblkgrp)%v)
               any_data_exists = .true.
            ELSEIF (present(defval)) THEN
               allocate (blks(iblkgrp)%v (ndim1, ndim2, ndim3, ndim4, ntot))
               blks(iblkgrp)%v(:,:,:,:,:) = defval
            ELSE
               any_missing = .true.
               write(*,*) 'Error : required data '//trim(dataname) &
                  //' missing in '//trim(fileblock)
            ENDIF
         ENDDO
      ENDIF

      CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)
      CALL mpi_allreduce (MPI_IN_PLACE, any_missing, 1, MPI_LOGICAL, MPI_LOR, p_comm_glb, p_err)

      IF (.not. any_data_exists) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            IF (.not. present(defval)) THEN
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found.'
               CALL CoLM_stop ()
            ELSE
               write(*,*) 'Warning : restart data '//trim(dataname) &
                  //' in '//trim(filename)//' not found, default value is used.'
            ENDIF
         ENDIF
         IF (.not. present(defval)) CALL mpi_barrier (p_comm_glb, p_err)
         IF (present(defval) .and. pixelset%nset > 0) rdata(:,:,:,:,:) = defval
         RETURN
      ENDIF

      IF (any_missing) THEN
         IF (allocated(blks)) deallocate (blks)
         IF (p_iam_glb == p_root) THEN
            write(*,*) 'Error : required data '//trim(dataname) &
               //' missing in one or more blocks of '//trim(filename)
            CALL CoLM_stop ()
         ENDIF
         CALL mpi_barrier (p_comm_glb, p_err)
      ENDIF

      IF (pixelset%nblkgrp > 0) THEN
         allocate (scnt(0:p_np_glb-1), sdsp(0:p_np_glb-1))
         scnt = 0
         sdsp = 0
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)
            owner = flat_block_owner(iblkgrp, iblk, jblk)
            vlen_me = pixelset%vecgs%vlen(iblk,jblk)
            IF (vlen_me > 0) THEN
               allocate (rbuff (ndim1, ndim2, ndim3, ndim4, vlen_me))
            ELSE
               allocate (rbuff (1, 1, 1, 1, 1))
            ENDIF

            IF (owner == p_iam_glb) THEN
               IF (.not. allocated(blks(iblkgrp)%v)) THEN
                  ! Reached only for empty (ntot == 0) blocks; missing required
                  ! variables in non-empty blocks were already aborted above.
                  ntot = max(1, sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
                  allocate (blks(iblkgrp)%v (ndim1, ndim2, ndim3, ndim4, ntot))
                  blks(iblkgrp)%v(:,:,:,:,:) = 0._r8
               ENDIF
               scnt(:) = scale * pixelset%vecgs%vcnt(:,iblk,jblk)
               sdsp(:) = scale * pixelset%vecgs%vdsp(:,iblk,jblk)
               CALL mpi_scatterv (blks(iblkgrp)%v, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
               deallocate (blks(iblkgrp)%v)
            ELSE
               CALL mpi_scatterv (sdummy, scnt, sdsp, MPI_REAL8, &
                  rbuff, scale * vlen_me, MPI_REAL8, owner, p_comm_glb, p_err)
            ENDIF

            IF (vlen_me > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,:,:,:,istt:iend) = rbuff(:,:,:,:,1:vlen_me)
            ENDIF
            deallocate (rbuff)
         ENDDO
         deallocate (scnt, sdsp, blks)
      ENDIF
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (sbuff (ndim1,ndim2,ndim3,ndim4, pixelset%vecgs%vlen(iblk,jblk)))
            ntot_io = pixelset%vecgs%vlen(iblk,jblk)
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (ntot_io > 0) THEN
               IF (ncio_var_exist(fileblock,dataname,readflag=.false.)) THEN
                  CALL check_vector_read_dims (fileblock, dataname, (/ndim1, ndim2, ndim3, ndim4, ntot_io/))
                  CALL ncio_read_serial (fileblock, dataname, sbuff)
                  any_data_exists = .true.
               ELSEIF (present(defval)) THEN
                  sbuff(:,:,:,:,:) = defval
               ELSE
                  write(*,*) 'Error : required data '//trim(dataname) &
                     //' missing in '//trim(fileblock)
                  CALL CoLM_stop ()
               ENDIF
            ENDIF

#ifdef USEMPI
            CALL mpi_scatterv ( &
               sbuff, ndim1 * ndim2 * ndim3 * ndim4 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * ndim2 * ndim3 * ndim4 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               MPI_IN_PLACE, 0, MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rdata(:,:,:,:,istt:iend) = sbuff
#endif

            deallocate (sbuff)

         ENDDO

#ifdef USEMPI
         CALL mpi_allreduce (MPI_IN_PLACE, any_data_exists, 1, MPI_LOGICAL, MPI_LOR, p_comm_io, p_err)
#endif
         IF (.not. any_data_exists) THEN
            IF (p_iam_io == p_root) THEN
               IF (.not. present(defval)) THEN
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found.'
                  CALL CoLM_stop ()
               ELSE
                  write(*,*) 'Warning : restart data '//trim(dataname) &
                     //' in '//trim(filename)//' not found, default value is used.'
               ENDIF
            ENDIF
         ENDIF
      ENDIF

#ifdef USEMPI
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (rbuff (ndim1,ndim2,ndim3,ndim4, pixelset%vecgs%vlen(iblk,jblk)))
            ELSE
               allocate (rbuff(1,1,1,1,1))
            ENDIF

            CALL mpi_scatterv ( &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               rbuff, ndim1 * ndim2 * ndim3 * ndim4 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               rdata(:,:,:,:,istt:iend) = rbuff
            ENDIF

            IF (allocated(rbuff)) deallocate (rbuff)

         ENDDO

      ENDIF
#endif
#endif

   END SUBROUTINE ncio_read_vector_real8_5d


   !---------------------------------------------------------
   SUBROUTINE ncio_create_file_vector (filename, pixelset)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   type(pixelset_type), intent(in) :: pixelset

   ! Local variables
   integer :: iblkgrp, iblk, jblk
   character(len=256) :: fileblock

#ifdef FLAT_SPMD
      IF (p_iam_glb == p_root) THEN
#else
      IF (p_is_io) THEN
#endif
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            CALL get_filename_block (filename, iblk, jblk, fileblock)
            CALL ncio_create_file (fileblock)

         ENDDO
      ENDIF

   END SUBROUTINE ncio_create_file_vector

   !---------------------------------------------------------
   SUBROUTINE ncio_define_dimension_vector (filename, pixelset, dimname, dimlen)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*),    intent(in) :: filename
   type(pixelset_type), intent(in) :: pixelset
   character(len=*), intent(in)  :: dimname
   integer, intent(in), optional :: dimlen

   ! Local variables
   integer :: iblkgrp, iblk, jblk
   character(len=256) :: fileblock
   logical :: fexists

#ifdef FLAT_SPMD
      IF (p_iam_glb == p_root) THEN
#else
      IF (p_is_io) THEN
#endif
         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            CALL get_filename_block (filename, iblk, jblk, fileblock)
            inquire (file=trim(fileblock), exist=fexists)
            IF (.not. fexists) THEN
               CALL ncio_create_file (fileblock)
            ENDIF

            IF (present(dimlen)) THEN
               CALL ncio_define_dimension (fileblock, trim(dimname), dimlen)
            ELSE
#ifdef FLAT_SPMD
               CALL ncio_define_dimension (fileblock, trim(dimname), &
                  sum(pixelset%vecgs%vcnt(:,iblk,jblk)))
#else
               CALL ncio_define_dimension (fileblock, trim(dimname), &
                  pixelset%vecgs%vlen(iblk,jblk))
#endif
            ENDIF

         ENDDO
      ENDIF

   END SUBROUTINE ncio_define_dimension_vector

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_int32_1d ( &
         filename, dataname, dimname, pixelset, wdata, compress_level)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dimname
   type(pixelset_type), intent(in) :: pixelset
   integer, intent(in) :: wdata (:)

   integer, intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   integer, allocatable :: sbuff(:), rbuff(:)

#ifdef FLAT_SPMD
      DO iblkgrp = 1, pixelset%nblkgrp
         iblk = pixelset%xblkgrp(iblkgrp)
         jblk = pixelset%yblkgrp(iblkgrp)

         allocate (sbuff(max(1,pixelset%vecgs%vlen(iblk,jblk))))
         IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            sbuff(1:pixelset%vecgs%vlen(iblk,jblk)) = wdata(istt:iend)
         ENDIF
         IF (p_iam_glb == p_root) THEN
            allocate (rbuff(sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
         ELSE
            allocate (rbuff(1))
         ENDIF

         CALL mpi_gatherv (sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER, &
            rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
            pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER, &
            p_root, p_comm_glb, p_err)

         IF (p_iam_glb == p_root) THEN
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname, &
                  compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF
         ENDIF
         deallocate (sbuff, rbuff)
      ENDDO
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_INTEGER, &
               rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(istt:iend)
#endif

            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname, &
                  compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF

            deallocate (rbuff)

         ENDDO

      ENDIF
#endif

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(istt:iend)
            ELSE
               allocate (sbuff (1))
            ENDIF

            CALL mpi_gatherv ( &
               sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER, &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_int32_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_logical_1d ( &
         filename, dataname, dimname, pixelset, wdata, compress_level)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dimname
   type(pixelset_type), intent(in) :: pixelset
   logical, intent(in) :: wdata (:)

   integer, intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend, i
   character(len=256) :: fileblock
   integer(1), allocatable :: sbuff(:), rbuff(:)

#ifdef FLAT_SPMD
      DO iblkgrp = 1, pixelset%nblkgrp
         iblk = pixelset%xblkgrp(iblkgrp)
         jblk = pixelset%yblkgrp(iblkgrp)

         allocate (sbuff(max(1,pixelset%vecgs%vlen(iblk,jblk))))
         IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            DO i = istt, iend
               IF (wdata(i)) THEN
                  sbuff(i-istt+1) = 1
               ELSE
                  sbuff(i-istt+1) = 0
               ENDIF
            ENDDO
         ENDIF
         IF (p_iam_glb == p_root) THEN
            allocate (rbuff(sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
         ELSE
            allocate (rbuff(1))
         ENDIF

         CALL mpi_gatherv (sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER1, &
            rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
            pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER1, &
            p_root, p_comm_glb, p_err)

         IF (p_iam_glb == p_root) THEN
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname, &
                  compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF
         ENDIF
         deallocate (sbuff, rbuff)
      ENDDO
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_INTEGER1, &
               rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER1, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            DO i = istt, iend
               IF(wdata(i))THEN
                  rbuff(i-istt+1) = 1
               ELSE
                  rbuff(i-istt+1) = 0
               ENDIF
            ENDDO
#endif

            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname, &
                  compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF

            deallocate (rbuff)

         ENDDO

      ENDIF
#endif

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               DO i = istt, iend
                  IF(wdata(i))THEN
                     sbuff(i-istt+1) = 1
                  ELSE
                     sbuff(i-istt+1) = 0
                  ENDIF
               ENDDO
            ELSE
               allocate (sbuff (1))
            ENDIF

            CALL mpi_gatherv ( &
               sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER1, &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER1, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_logical_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_int32_3d ( &
         filename, dataname, dim1name, ndim1, dim2name, ndim2, &
         dim3name, pixelset, wdata, compress_level)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dim1name, dim2name, dim3name
   type(pixelset_type), intent(in) :: pixelset
   integer, intent(in) :: ndim1, ndim2
   integer, intent(in) :: wdata (:,:,:)

   integer, intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   integer, allocatable :: sbuff(:,:,:), rbuff(:,:,:)

      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

#ifdef FLAT_SPMD
            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1))
            ENDIF
            IF (p_iam_glb == p_root) THEN
               allocate (rbuff (ndim1,ndim2,sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
            ELSE
               allocate (rbuff (1,1,1))
            ENDIF
            CALL mpi_gatherv (sbuff, ndim1*ndim2*pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER, &
               rbuff, ndim1*ndim2*pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1*ndim2*pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER, &
               p_root, p_comm_glb, p_err)
#else
            allocate (rbuff (ndim1,ndim2,pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_INTEGER, &
               rbuff, ndim1*ndim2*pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1*ndim2*pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(:,:,istt:iend)
#endif
#endif

#ifdef FLAT_SPMD
            IF (p_iam_glb == p_root) THEN
#endif
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name)
            ENDIF
#ifdef FLAT_SPMD
            ENDIF
#endif

            deallocate (rbuff)
#ifdef FLAT_SPMD
            deallocate (sbuff)
#endif

         ENDDO

      ENDIF

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2, pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1))
            ENDIF

            CALL mpi_gatherv ( &
               sbuff, ndim1*ndim2*pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER, &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_int32_3d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_int64_1d ( &
         filename, dataname, dimname, pixelset, wdata, compress_level)

   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dimname
   type(pixelset_type), intent(in) :: pixelset
   integer*8, intent(in) :: wdata (:)

   integer, intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   integer*8, allocatable :: sbuff(:), rbuff(:)

#ifdef FLAT_SPMD
      DO iblkgrp = 1, pixelset%nblkgrp
         iblk = pixelset%xblkgrp(iblkgrp)
         jblk = pixelset%yblkgrp(iblkgrp)

         allocate (sbuff(max(1,pixelset%vecgs%vlen(iblk,jblk))))
         IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            sbuff(1:pixelset%vecgs%vlen(iblk,jblk)) = wdata(istt:iend)
         ENDIF
         IF (p_iam_glb == p_root) THEN
            allocate (rbuff(sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
         ELSE
            allocate (rbuff(1))
         ENDIF

         CALL mpi_gatherv (sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER8, &
            rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
            pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER8, &
            p_root, p_comm_glb, p_err)

         IF (p_iam_glb == p_root) THEN
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname, &
                  compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF
         ENDIF
         deallocate (sbuff, rbuff)
      ENDDO
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_INTEGER8, &
               rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_INTEGER8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(istt:iend)
#endif

            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname, &
                  compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF

            deallocate (rbuff)

         ENDDO

      ENDIF
#endif

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(istt:iend)
            ELSE
               allocate (sbuff (1))
            ENDIF

            CALL mpi_gatherv ( &
               sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_INTEGER8, &
               MPI_INULL_P, MPI_INULL_P, MPI_INULL_P, MPI_INTEGER8, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_int64_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_real8_1d ( &
         filename, dataname, dimname, pixelset, wdata, compress_level)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dimname
   type(pixelset_type), intent(in) :: pixelset
   real(r8), intent(in) :: wdata (:)

   integer, intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:), rbuff(:)

#ifdef FLAT_SPMD
      DO iblkgrp = 1, pixelset%nblkgrp
         iblk = pixelset%xblkgrp(iblkgrp)
         jblk = pixelset%yblkgrp(iblkgrp)

         allocate (sbuff(max(1,pixelset%vecgs%vlen(iblk,jblk))))
         IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            sbuff(1:pixelset%vecgs%vlen(iblk,jblk)) = wdata(istt:iend)
         ENDIF
         IF (p_iam_glb == p_root) THEN
            allocate (rbuff(sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
         ELSE
            allocate (rbuff(1))
         ENDIF

         CALL mpi_gatherv (sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
            rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
            pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
            p_root, p_comm_glb, p_err)

         IF (p_iam_glb == p_root) THEN
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dimname, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF
         ENDIF
         deallocate (sbuff, rbuff)
      ENDDO
#else
      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            allocate (rbuff (pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv ( MPI_IN_PLACE, 0, MPI_REAL8, &
               rbuff, pixelset%vecgs%vcnt(:,iblk,jblk), &
               pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(istt:iend)
#endif

            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dimname, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, dimname)
            ENDIF

            deallocate (rbuff)

         ENDDO

      ENDIF
#endif

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(istt:iend)
            ELSE
               allocate (sbuff (1))
            ENDIF

            CALL mpi_gatherv ( &
               sbuff, pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_real8_1d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_real8_2d ( &
         filename, dataname, dim1name, ndim1, &
         dim2name, pixelset, wdata, compress_level)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dim1name, dim2name
   integer,  intent(in) :: ndim1
   type(pixelset_type), intent(in) :: pixelset
   real(r8), intent(in) :: wdata (:,:)

   integer,  intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:), rbuff(:,:)

      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

#ifdef FLAT_SPMD
            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,istt:iend)
            ELSE
               allocate (sbuff (1,1))
            ENDIF
            IF (p_iam_glb == p_root) THEN
               allocate (rbuff (ndim1,sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
            ELSE
               allocate (rbuff (1,1))
            ENDIF
            CALL mpi_gatherv (sbuff, ndim1*pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               rbuff, ndim1*pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1*pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_glb, p_err)
#else
            allocate (rbuff (ndim1, pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_REAL8, &
               rbuff, ndim1 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(:,istt:iend)
#endif
#endif

#ifdef FLAT_SPMD
            IF (p_iam_glb == p_root) THEN
#endif
            CALL get_filename_block (filename, iblk, jblk, fileblock)

            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name)
            ENDIF
#ifdef FLAT_SPMD
            ENDIF
#endif

            deallocate (rbuff)
#ifdef FLAT_SPMD
            deallocate (sbuff)
#endif

         ENDDO

      ENDIF

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,istt:iend)
            ELSE
               allocate (sbuff (1,1))
            ENDIF

            CALL mpi_gatherv ( &
               sbuff, ndim1 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_real8_2d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_real8_3d ( &
         filename, dataname, dim1name, ndim1, dim2name, ndim2, &
         dim3name, pixelset, wdata, compress_level)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dim1name, dim2name, dim3name
   type(pixelset_type), intent(in) :: pixelset
   integer,  intent(in) :: ndim1, ndim2
   real(r8), intent(in) :: wdata (:,:,:)

   integer,  intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:,:), rbuff(:,:,:)

      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

#ifdef FLAT_SPMD
            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1))
            ENDIF
            IF (p_iam_glb == p_root) THEN
               allocate (rbuff (ndim1,ndim2,sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
            ELSE
               allocate (rbuff (1,1,1))
            ENDIF
            CALL mpi_gatherv (sbuff, ndim1*ndim2*pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               rbuff, ndim1*ndim2*pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1*ndim2*pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_glb, p_err)
#else
            allocate (rbuff (ndim1, ndim2, pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_REAL8, &
               rbuff, ndim1 * ndim2 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * ndim2 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(:,:,istt:iend)
#endif
#endif

#ifdef FLAT_SPMD
            IF (p_iam_glb == p_root) THEN
#endif
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name)
            ENDIF
#ifdef FLAT_SPMD
            ENDIF
#endif

            deallocate (rbuff)
#ifdef FLAT_SPMD
            deallocate (sbuff)
#endif

         ENDDO

      ENDIF

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1))
            ENDIF

            CALL mpi_gatherv ( sbuff, &
               ndim1 * ndim2 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_real8_3d

   !---------------------------------------------------------
   SUBROUTINE ncio_write_vector_real8_4d ( &
         filename, dataname, dim1name, ndim1, dim2name, ndim2, dim3name, ndim3, &
         dim4name, pixelset, wdata, compress_level)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dim1name, dim2name, dim3name, dim4name
   integer,  intent(in) :: ndim1, ndim2, ndim3
   type(pixelset_type), intent(in) :: pixelset
   real(r8), intent(in) :: wdata (:,:,:,:)

   integer,  intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:,:,:), rbuff(:,:,:,:)

      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

#ifdef FLAT_SPMD
            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,ndim3,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1,1))
            ENDIF
            IF (p_iam_glb == p_root) THEN
               allocate (rbuff (ndim1,ndim2,ndim3,sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
            ELSE
               allocate (rbuff (1,1,1,1))
            ENDIF
            CALL mpi_gatherv (sbuff, ndim1*ndim2*ndim3*pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               rbuff, ndim1*ndim2*ndim3*pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1*ndim2*ndim3*pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_glb, p_err)
#else
            allocate (rbuff (ndim1, ndim2, ndim3, pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_REAL8, &
               rbuff, ndim1 * ndim2 * ndim3 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * ndim2 * ndim3 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(:,:,:,istt:iend)
#endif
#endif

#ifdef FLAT_SPMD
            IF (p_iam_glb == p_root) THEN
#endif
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name, dim4name, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name, dim4name)
            ENDIF
#ifdef FLAT_SPMD
            ENDIF
#endif

            deallocate (rbuff)
#ifdef FLAT_SPMD
            deallocate (sbuff)
#endif

         ENDDO

      ENDIF

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,ndim3,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1,1))
            ENDIF

            CALL mpi_gatherv ( sbuff, &
               ndim1 * ndim2 * ndim3 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_real8_4d


   !------------------------------------------------
   SUBROUTINE ncio_write_vector_real8_5d ( &
         filename, dataname, dim1name, ndim1, dim2name, ndim2, &
         dim3name, ndim3, dim4name, ndim4, dim5name, pixelset, wdata, compress_level)

   USE MOD_Precision
   USE MOD_NetCDFSerial
   USE MOD_SPMD_Task
   USE MOD_Block
   USE MOD_Pixelset
   IMPLICIT NONE

   character(len=*), intent(in) :: filename
   character(len=*), intent(in) :: dataname
   character(len=*), intent(in) :: dim1name, dim2name, dim3name, dim4name, dim5name
   type(pixelset_type), intent(in) :: pixelset
   integer,  intent(in) :: ndim1, ndim2, ndim3, ndim4
   real(r8), intent(in) :: wdata (:,:,:,:,:)

   integer,  intent(in), optional :: compress_level

   ! Local variables
   integer :: iblkgrp, iblk, jblk, istt, iend
   character(len=256) :: fileblock
   real(r8), allocatable :: sbuff(:,:,:,:,:), rbuff(:,:,:,:,:)

      IF (p_is_io) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

#ifdef FLAT_SPMD
            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,ndim3,ndim4,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1,1,1))
            ENDIF
            IF (p_iam_glb == p_root) THEN
               allocate (rbuff (ndim1,ndim2,ndim3,ndim4,sum(pixelset%vecgs%vcnt(:,iblk,jblk))))
            ELSE
               allocate (rbuff (1,1,1,1,1))
            ENDIF
            CALL mpi_gatherv (sbuff, ndim1*ndim2*ndim3*ndim4*pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               rbuff, ndim1*ndim2*ndim3*ndim4*pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1*ndim2*ndim3*ndim4*pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_glb, p_err)
#else
            allocate (rbuff (ndim1, ndim2, ndim3, ndim4, pixelset%vecgs%vlen(iblk,jblk)))
#ifdef USEMPI
            CALL mpi_gatherv (MPI_IN_PLACE, 0, MPI_REAL8, &
               rbuff, ndim1 * ndim2 * ndim3 * ndim4 * pixelset%vecgs%vcnt(:,iblk,jblk), &
               ndim1 * ndim2 * ndim3 * ndim4 * pixelset%vecgs%vdsp(:,iblk,jblk), MPI_REAL8, &
               p_root, p_comm_group, p_err)
#else
            istt = pixelset%vecgs%vstt(iblk,jblk)
            iend = pixelset%vecgs%vend(iblk,jblk)
            rbuff = wdata(:,:,:,:,istt:iend)
#endif
#endif

#ifdef FLAT_SPMD
            IF (p_iam_glb == p_root) THEN
#endif
            CALL get_filename_block (filename, iblk, jblk, fileblock)
            IF (present(compress_level)) THEN
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name, dim4name, dim5name, compress = compress_level)
            ELSE
               CALL ncio_write_serial (fileblock, dataname, rbuff, &
                  dim1name, dim2name, dim3name, dim4name, dim5name)
            ENDIF
#ifdef FLAT_SPMD
            ENDIF
#endif

            deallocate (rbuff)
#ifdef FLAT_SPMD
            deallocate (sbuff)
#endif

         ENDDO

      ENDIF

#if defined(USEMPI) && !defined(FLAT_SPMD)
      IF (p_is_worker) THEN

         DO iblkgrp = 1, pixelset%nblkgrp
            iblk = pixelset%xblkgrp(iblkgrp)
            jblk = pixelset%yblkgrp(iblkgrp)

            IF (pixelset%vecgs%vlen(iblk,jblk) > 0) THEN
               allocate (sbuff (ndim1,ndim2,ndim3,ndim4,pixelset%vecgs%vlen(iblk,jblk)))
               istt = pixelset%vecgs%vstt(iblk,jblk)
               iend = pixelset%vecgs%vend(iblk,jblk)
               sbuff = wdata(:,:,:,:,istt:iend)
            ELSE
               allocate (sbuff (1,1,1,1,1))
            ENDIF

            CALL mpi_gatherv ( sbuff, &
               ndim1 * ndim2 * ndim3 * ndim4 * pixelset%vecgs%vlen(iblk,jblk), MPI_REAL8, &
               MPI_RNULL_P, MPI_INULL_P, MPI_INULL_P, MPI_REAL8, & ! insignificant on workers
               p_root, p_comm_group, p_err)

            IF (allocated(sbuff)) deallocate (sbuff)

         ENDDO

      ENDIF
#endif

   END SUBROUTINE ncio_write_vector_real8_5d
   !------------------------------------------------


END MODULE MOD_NetCDFVector
