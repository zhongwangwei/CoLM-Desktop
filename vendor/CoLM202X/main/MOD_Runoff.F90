#include <define.h>

MODULE MOD_Runoff

!-----------------------------------------------------------------------
   USE MOD_Precision
   USE MOD_Namelist, only: DEF_TOPMOD_method, DEF_TUNING_SOIL_ICE_IMPEDANCE, &
      DEF_TUNING_TOPMOD_DECAY, DEF_TUNING_SIMPLE_VIC_DS, DEF_TUNING_SIMPLE_VIC_WS
   IMPLICIT NONE
   SAVE

! PUBLIC MEMBER FUNCTIONS:
   PUBLIC :: SurfaceRunoff_TOPMOD
   PUBLIC :: SubsurfaceRunoff_TOPMOD
   PUBLIC :: Runoff_XinAnJiang
   PUBLIC :: Runoff_SimpleVIC
   PUBLIC :: SubsurfaceRunoff_SimpleVIC


!-----------------------------------------------------------------------

   ! 近饱和诊断阈值，见 Runoff_SimpleVIC 里 f_frcsat 的注释。
   real(r8), parameter :: saturated_gap_tolerance = 1.e-12_r8

CONTAINS

   SUBROUTINE SurfaceRunoff_TOPMOD (nl_soil,wimp,porsl,psi0,hksati,&
                                    fsatmax,fsatdcf,&
                                    z_soisno,dz_soisno,zi_soisno,&
                                    eff_porosity,icefrac,zwt,gwat,&
                                    rsur,rsur_se,rsur_ie,&
                                    topoweti,alp_twi,chi_twi,mu_twi,frcsat,eta_out)

!=======================================================================
!  the original code was provide by Robert E. Dickinson based on
!  following clues: a water table level determination level added
!  including highland and lowland levels and fractional area of wetland
!  (water table above the surface.  Runoff is parametrized from the
!  lowlands in terms of precip incident on wet areas and a base flow,
!  where these are estimated using ideas from TOPMODEL.
!
!  Author : Yongjiu Dai, 07/29/2002, Guoyue Niu, 06/2012
!=======================================================================

   USE MOD_Vars_Global,     only: spval
   USE MOD_IncompleteGamma, only: GRATIO
   USE MOD_SPMD_Task
   IMPLICIT NONE

!-------------------------- Dummy Arguments ----------------------------

   integer, intent(in) :: nl_soil   ! number of soil layers
   real(r8), intent(in) :: &
        ! wtfact,                 &! (updated to gridded 'fsatmax' data)
                                   ! fraction of model area with high water table
        wimp,                     &! water impermeable if porosity less than wimp
        porsl(1:nl_soil),         &! saturated volumetric soil water content(porosity)
        psi0(1:nl_soil),          &! saturated soil suction (mm) (NEGATIVE)
        hksati(1:nl_soil),        &! hydraulic conductivity at saturation (mm h2o/s)
        fsatmax,                  &! maximum fraction of saturation area [-]
        fsatdcf,                  &! decay factor in calc of fraction of saturation area [1/m]
        z_soisno(1:nl_soil),      &! layer depth (m)
        dz_soisno(1:nl_soil),     &! layer thickness (m)
        zi_soisno(0:nl_soil),     &! interface level below a "z" level (m)
        eff_porosity(1:nl_soil),  &! effective porosity = porosity - vol_ice
        icefrac(1:nl_soil),       &! ice fraction (-)
        gwat,                     &! net water input from top
        zwt                        ! the depth from ground (soil) surface to water table [m]

   real(r8), intent(out) :: rsur   ! surface runoff (mm h2o/s)
   real(r8), intent(out), optional :: rsur_se! saturation excess surface runoff (mm h2o/s)
   real(r8), intent(out), optional :: rsur_ie! infiltration excess surface runoff (mm h2o/s)

   real(r8), intent(in),  optional :: topoweti
   real(r8), intent(in),  optional :: alp_twi, chi_twi, mu_twi
   real(r8), intent(out), optional :: frcsat
   real(r8), intent(out), optional :: eta_out

!-------------------------- Local Variables ----------------------------

   real(r8) qinmax       ! maximum infiltration capability
   real(r8) fsat         ! fractional area with water table at surface

   real(r8) eta, pgr0, pgr1, qgr, gfun
   integer  niter

   ! updated to gridded 'fsatdcf' (by Shupeng Zhang)
   ! real(r8), parameter :: fff = 0.5   ! runoff decay factor (m-1)

!-----------------------------------------------------------------------

      eta = spval

      !fraction of saturated area (updated to gridded 'fsatmax' and 'fsatdcf')
      !fsat = wtfact*min(1.0,exp(-0.5*fff*zwt))
      ! method 2 without the TWI distribution falls back to method 0/1 (CoLM-SYSU/CoLM#507)
      IF ((DEF_TOPMOD_method == 0) .or. (DEF_TOPMOD_method == 1) &
         .or. ((DEF_TOPMOD_method == 2) .and. (.not. (present(topoweti) &
         .and. present(alp_twi) .and. present(chi_twi) .and. present(mu_twi))))) THEN

         fsat = fsatmax * exp(- fsatdcf * DEF_TUNING_TOPMOD_DECAY * zwt)

      ELSE

         IF (zwt <= 0.) THEN

            fsat = 1.
            eta  = mu_twi

         ELSE

            ! Newton iteration must start above the distribution's lower bound mu_twi,
            ! otherwise x = 0, pgr0 = 0 and the patch is taken as fully saturated
            ! whatever zwt is. topoweti is the mean mu + alp*chi for consistent data.
            IF (topoweti > mu_twi) THEN
               eta = topoweti
            ELSE
               eta = mu_twi + alp_twi*chi_twi
            ENDIF
            niter = 0
            DO WHILE (niter < 20)
               niter = niter + 1
               CALL GRATIO (alp_twi+1, max(0._r8, (eta-mu_twi)/chi_twi), pgr1, qgr, 0)
               CALL GRATIO (alp_twi,   max(0._r8, (eta-mu_twi)/chi_twi), pgr0, qgr, 0)
               gfun = ((eta-mu_twi)*pgr0 - chi_twi*alp_twi*pgr1)/DEF_TUNING_TOPMOD_DECAY - zwt

               IF (abs(gfun) > 1.e-6) THEN
                  eta = mu_twi + (chi_twi * alp_twi * pgr1 + DEF_TUNING_TOPMOD_DECAY*zwt) / pgr0
               ELSE
                  EXIT
               ENDIF
            ENDDO

            IF (abs(gfun) > 1.e-6) THEN
               write(*,*) 'Fail to converge in TOPModel: (alp,chi,mu,twi,zwt,gfun) = ', &
                  alp_twi, chi_twi, mu_twi, topoweti, zwt, gfun
            ENDIF

            CALL GRATIO (alp_twi, (eta-mu_twi)/chi_twi, pgr0, qgr, 0)

            fsat = qgr

         ENDIF

         IF (present(eta_out)) THEN
            eta_out = eta
         ENDIF

      ENDIF

      IF (present(frcsat)) THEN
         frcsat = fsat
      ENDIF

! Maximum infiltration capacity
      qinmax = minval(10.**(-6.0*icefrac(1:min(3,nl_soil)))*hksati(1:min(3,nl_soil)))
      IF(eff_porosity(1)<wimp) qinmax = 0.

! Surface runoff
      rsur = fsat*max(0.0,gwat) + (1.-fsat)*max(0.,gwat-qinmax)

      IF (present(rsur_se)) THEN
         rsur_se = fsat*max(0.0,gwat)
      ENDIF

      IF (present(rsur_ie)) THEN
         rsur_ie = (1.-fsat)*max(0.,gwat-qinmax)
      ENDIF

   END SUBROUTINE SurfaceRunoff_TOPMOD

! -------------------------------------------------------------------------
   SUBROUTINE SubsurfaceRunoff_TOPMOD (nl_soil, icefrac, dz_soisno, zi_soisno, zwt, rsubst, &
         hksati, topoweti, eta)

   IMPLICIT NONE

!-------------------------- Dummy Arguments ----------------------------
   integer,  intent(in) :: nl_soil                 !
   real(r8), intent(in) :: icefrac(1:nl_soil)      ! ice fraction (-)

   real(r8), intent(in) :: dz_soisno  (1:nl_soil)  ! layer depth (m)
   real(r8), intent(in) :: zi_soisno  (0:nl_soil)  ! interface level below a "z" level (m)

   real(r8), intent(in)  :: zwt    ! the depth from ground (soil) surface to water table [m]
   real(r8), intent(out) :: rsubst ! subsurface runoff (positive = out of soil column) (mm H2O /s)

   real(r8), intent(in), optional :: hksati (1:nl_soil)
   real(r8), intent(in), optional :: topoweti
   real(r8), intent(in), optional :: eta

!-------------------------- Local Variables ----------------------------

   integer  :: j                ! indices
   integer  :: jwt              ! index of the soil layer right above the water table (-)
   real(r8) :: dzmm(1:nl_soil)  ! layer thickness (mm)

   real(r8) :: dzsum
   real(r8) :: icefracsum
   real(r8) :: fracice_rsub
   real(r8) :: imped
!-----------------------------------------------------------------------

      DO j = 1,nl_soil
         dzmm(j) = dz_soisno(j)*1000.
      ENDDO

      jwt = nl_soil
      ! allow jwt to equal zero when zwt is in top layer
      DO j = 1, nl_soil
         IF(zwt <= zi_soisno(j)) THEN
            jwt = j-1
            EXIT
         ENDIF
      ENDDO

      !-- Topographic runoff  --
      dzsum = 0.
      icefracsum = 0.
      DO j = max(jwt,1), nl_soil
         dzsum = dzsum + dzmm(j)
         icefracsum = icefracsum + icefrac(j) * dzmm(j)
      ENDDO
      ! add ice impedance factor to baseflow
      fracice_rsub = max(0.,exp(-3.*(1.-(icefracsum/dzsum)))-exp(-3.))/(1.0-exp(-3.))
      imped = max(0.,1.-fracice_rsub)

      IF ((DEF_TOPMOD_method == 1) .and. present(hksati) .and. present(topoweti)) THEN
         rsubst = imped * 3.e4 * sum(hksati(1:nl_soil))/nl_soil / DEF_TUNING_TOPMOD_DECAY * &
            exp(-topoweti) * exp(-DEF_TUNING_TOPMOD_DECAY*zwt)
      ELSEIF ((DEF_TOPMOD_method == 2) .and. present(hksati) .and. present(eta)) THEN
         rsubst = imped * 3.e3 * sum(hksati(1:nl_soil))/nl_soil / DEF_TUNING_TOPMOD_DECAY * exp(-eta)
      ELSE
         rsubst = imped * 5.5e-3 * exp(-2.5*zwt)
      ENDIF

   END SUBROUTINE SubsurfaceRunoff_TOPMOD

! -------------------------------------------------------------------------
   SUBROUTINE Runoff_XinAnJiang ( &
         nl_soil, dz_soisno, eff_porosity, vol_liq, elvstd, gwat, deltim, &
         rsur, rsubst, frcsat)

   USE MOD_Precision
   IMPLICIT NONE

   integer,  intent(in) :: nl_soil ! number of soil layers

   real(r8), intent(in) :: &
        dz_soisno   (1:nl_soil),  &! layer thickness (m)
        eff_porosity(1:nl_soil),  &! effective porosity = porosity - vol_ice
        vol_liq     (1:nl_soil),  &! partial volume of liquid water in layer
        elvstd,                   &! standard deviation of elevation (m)
        gwat,                     &! net water input from top
        deltim                     ! time step (s)

   real(r8), intent(out) :: rsur   ! surface runoff (mm h2o/s)
   real(r8), intent(out) :: rsubst ! subsurface runoff (mm h2o/s)

   real(r8), intent(out), optional :: frcsat

   ! Local Variables
   real(r8) :: btopo, watin, w_int, wsat_int, wtmp, infil
   real(r8), parameter :: sigmin = 100.
   real(r8), parameter :: sigmax = 1000.

      watin = gwat * deltim / 1000.

      btopo = (elvstd - sigmin) / (elvstd + sigmax)
      btopo = min(max(btopo, 0.01), 0.5)

      w_int    = sum(vol_liq     (1:6) * dz_soisno(1:6))
      wsat_int = sum(eff_porosity(1:6) * dz_soisno(1:6))

      w_int = max(min(w_int, wsat_int), 0.)

      IF (present(frcsat)) THEN
         ! 与 Runoff_SimpleVIC 同一个近饱和病态：1.-w_int/wsat_int 只剩几个 ulp 时
         ! 幂运算会把它放大成假"未饱和"，把相对差距在阈值内的状态按饱和处理。
         IF (wsat_int > 0._r8 .and. wsat_int - w_int <= saturated_gap_tolerance*wsat_int) THEN
            frcsat = 1._r8
         ELSE
            frcsat = 1.-(1.-w_int/wsat_int)**(btopo/(1.+btopo))
         ENDIF
      ENDIF

      IF (watin <= 0.) THEN

         rsur   = 0.
         rsubst = 0.

      ELSE

         wtmp  = (1-w_int/wsat_int)**(1/(btopo+1)) - watin/((btopo+1)*wsat_int)
         infil = wsat_int - w_int - wsat_int * (max(0., wtmp))**(btopo+1)

         infil = min(infil, watin)

         rsur   = (watin - infil) * 1000. / deltim
         rsubst = 0.

      ENDIF

   END SUBROUTINE Runoff_XinAnJiang


   ! -------------------------------------------------------------------------
   SUBROUTINE Runoff_SimpleVIC ( &
      nl_soil, dz_soisno, eff_porosity, vol_liq, BVIC, gwat, deltim, &
      rsur, rsubst, frcsat)

   USE MOD_Precision
   IMPLICIT NONE

   integer,  intent(in) :: nl_soil ! number of soil layers

   real(r8), intent(in) :: &
      dz_soisno   (1:nl_soil),  &  ! layer thickness (m)
      eff_porosity(1:nl_soil),  &  ! effective porosity = porosity - vol_ice
      vol_liq     (1:nl_soil),  &  ! partial volume of liquid water in layer
      BVIC,                     &  ! VIC infiltration parameter
      gwat,                     &  ! net water input from top
      deltim                       ! time step (s)

   real(r8), intent(out) :: rsur   ! surface runoff (mm h2o/s)
   real(r8), intent(out) :: rsubst ! subsurface runoff (mm h2o/s)

   real(r8), intent(out), optional :: frcsat

   ! Local Variables
   real(r8) :: btopo, watin, w_int, wsat_int, wtmp, infil
   real(r8) :: InfilExpFac, WaterDepthMax, WaterDepthInit, RunoffSurface, InfilVarTmp
   real(r8) :: SoilSaturateFrac

      watin = gwat * deltim / 1000. ! convert mm/s to m

      w_int    = sum(vol_liq     (1:6) * dz_soisno(1:6))
      wsat_int = sum(eff_porosity(1:6) * dz_soisno(1:6))

      w_int = max(min(w_int, wsat_int), 0.)

      InfilExpFac = BVIC / ( 1.0 + BVIC )

      ! 近饱和时 1.-w_int/wsat_int 只剩 1~2 个 ulp，幂运算会把这点舍入噪声
      ! 放大成 ~0.95 的假"未饱和"值（实测：宿主重构带来的末位差异就让 frcsat
      ! 在 1.0 与 0.955 之间翻转）。w_int 已按 eff_porosity 剪到 [0,wsat]，
      ! 这里把相对差距在 1e-12 以内的状态按饱和处理。诊断量因此对宿主重构
      ! 的浮点顺序不敏感；土壤水/径流状态不受影响（相同表达式只在 watin>0 时
      ! 参与入渗计算，且不经过这条阈值）。
      IF (present(frcsat)) THEN
         IF (wsat_int > 0._r8 .and. wsat_int - w_int <= saturated_gap_tolerance*wsat_int) THEN
            frcsat = 1._r8
         ELSE
            frcsat = 1.-(1.-w_int/wsat_int)**InfilExpFac
         ENDIF
      ENDIF

      IF (watin <= 0.) THEN
         rsur   = 0.
         rsubst = 0.
      ELSE
         ! fractional saturated area from soil moisture
         SoilSaturateFrac = 1.0 - (max(0.0, (1.0-(w_int/wsat_int))))**InfilExpFac
         SoilSaturateFrac = max(0.0, SoilSaturateFrac)
         SoilSaturateFrac = min(1.0, SoilSaturateFrac)

         ! Infiltration for the previous time-step soil moisture based on SoilSaturateFrac
         WaterDepthMax  = (1.0 + BVIC) * wsat_int
         WaterDepthInit = WaterDepthMax * (1.0 - (1.0 - SoilSaturateFrac)**(1.0/BVIC))

         ! Solve for surface runoff
         if ( WaterDepthMax <= 0.0 ) then
            RunoffSurface = watin
         ELSEIF   ( (WaterDepthInit + watin) > WaterDepthMax ) then
            !RunoffSurface = (WaterDepthInit + w_int) - WaterDepthMax
            RunoffSurface = watin - wsat_int + w_int
         ELSE
            InfilVarTmp  = 1.0 - ((WaterDepthInit +watin ) / WaterDepthMax)
            RunoffSurface =watin - wsat_int + w_int + wsat_int * (InfilVarTmp**(1.0+BVIC))
         ENDIF

         IF ( RunoffSurface < 0.0 ) RunoffSurface = 0.0
         IF ( RunoffSurface > watin) RunoffSurface = watin

         infil = watin - RunoffSurface
         rsur= RunoffSurface * 1000. / deltim
         rsubst = 0.
      ENDIF

   END SUBROUTINE Runoff_SimpleVIC

   ! -------------------------------------------------------------------------
   SUBROUTINE SubsurfaceRunoff_SimpleVIC ( &
      nl_soil, z_soisno, dz_soisno, wice_soisno, porsl, psi0, hksati, theta_r, &
      nprms, prms, zwt, rsubst)

   USE MOD_Precision
   USE MOD_Const_Physical,      only: denice, denh2o
   USE MOD_Vars_TimeInvariants, only: smpmax
   USE MOD_Hydro_SoilFunction,  only: soil_vliq_from_psi
   IMPLICIT NONE

   integer,  intent(in) :: nl_soil ! number of soil layers

   real(r8), intent(in) ::    &
      z_soisno   (1:nl_soil), &  ! layer depth (m)
      dz_soisno  (1:nl_soil), &  ! layer thickness (m)
      wice_soisno(1:nl_soil), &  ! ice lens (kg/m2)
      porsl      (1:nl_soil), &  ! saturated volumetric soil water content(porosity)
      psi0       (1:nl_soil), &  ! saturated soil suction (mm) (NEGATIVE)
      hksati     (1:nl_soil), &  ! hydraulic conductivity at saturation (mm h2o/s)
      theta_r    (1:nl_soil)     ! residual moisture content [-]

   integer,  intent(in) :: nprms
   real(r8), intent(in) :: prms(nprms, 1:nl_soil)

   real(r8), intent(in) :: zwt ! [m]

   real(r8), intent(out) :: rsubst ! subsurface runoff (mm h2o/s)

   ! Local Variables
   real(r8) :: Dsmax ! maximum subsurface flow
   real(r8) :: Wwb   ! (layer 8+9, from 0.83m to 2.30m) water storage at wilting point
   real(r8) :: Wmb   ! (layer 8+9, from 0.83m to 2.30m) maximum water storage
   real(r8) :: Wlb   ! (layer 8+9, from 0.83m to 2.30m) liquid water storage
   real(r8) :: Wab   ! (layer 8+9, from 0.83m to 2.30m) relative water storage

   real(r8) :: vol_ice, icefrac, eff_porosity, imped, hk
   integer  :: ilev

      Wwb   = 0.
      Wmb   = 0.
      Wlb   = 0.
      Dsmax = 0.
      DO ilev = 8, 9
         vol_ice = max(min(porsl(ilev), wice_soisno(ilev)/(dz_soisno(ilev)*denice)), 0.)
         eff_porosity = porsl(ilev) - vol_ice
         IF (eff_porosity <= theta_r(ilev)) CYCLE

         Wwb = Wwb + dz_soisno(ilev) * denh2o * &
            soil_vliq_from_psi (smpmax, eff_porosity, theta_r(ilev), psi0(ilev), nprms, prms(:,ilev))

         Wmb = Wmb + eff_porosity*dz_soisno(ilev)*denh2o

         Wlb = Wlb + dz_soisno(ilev) * denh2o * &
            soil_vliq_from_psi ( psi0(ilev)-max((zwt-z_soisno(ilev))*1.e3, 0.), &
            eff_porosity, theta_r(ilev), psi0(ilev), nprms, prms(:,ilev))

         icefrac = vol_ice/porsl(ilev)
         imped = 10.**(-DEF_TUNING_SOIL_ICE_IMPEDANCE*icefrac)
         hk    = imped * hksati(ilev)
         Dsmax = max(Dsmax, hk)
      ENDDO

      IF (Wmb <= Wwb) THEN
         rsubst = 0.
         RETURN
      ENDIF
      Wab = (Wlb-Wwb) / (Wmb-Wwb)
      Wab = min(max(Wab, 0.), 1.)

      IF (Wab <= DEF_TUNING_SIMPLE_VIC_WS) THEN
         rsubst = Dsmax * DEF_TUNING_SIMPLE_VIC_DS * (Wab/DEF_TUNING_SIMPLE_VIC_WS)
      ELSE
         rsubst = Dsmax * DEF_TUNING_SIMPLE_VIC_DS * (Wab/DEF_TUNING_SIMPLE_VIC_WS) + &
            Dsmax * (1-DEF_TUNING_SIMPLE_VIC_DS/DEF_TUNING_SIMPLE_VIC_WS) * &
            ((Wab-DEF_TUNING_SIMPLE_VIC_WS)/(1-DEF_TUNING_SIMPLE_VIC_WS))**2
      ENDIF

   END SUBROUTINE SubsurfaceRunoff_SimpleVIC

END MODULE MOD_Runoff
! ---------- EOP ------------
