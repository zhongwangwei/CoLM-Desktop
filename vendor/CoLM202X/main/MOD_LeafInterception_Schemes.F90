#include <define.h>
MODULE MOD_LeafInterception_Schemes
! -----------------------------------------------------------------
! !DESCRIPTION:
! Alternative canopy interception schemes wired into MOD_LeafInterception:
!   2: LEAF_interception_CLM4
!   3: LEAF_interception_CLM5
!   4: LEAF_interception_NOAHMP
!   5: LEAF_interception_MATSIRO
!   6: LEAF_interception_VIC
!   7: LEAF_interception_JULES
!   9: LEAF_interception_CoLM202x
!
! Adapted from extends/interception/MOD_LeafInterception_Extended.F90 with:
!   - subroutine-local scratch variables (safe under OpenMP)
!   - runtime DEF_USE_CoLMDEBUG guard instead of #ifdef CoLMDEBUG
!   - DEF_VEG_SNOW rain/snow pool synchronization for unified-storage schemes (2, 9)
!   - optional qdrp/xsc diagnostics for MaterialTransport gross interception

   USE MOD_Precision
   USE MOD_Const_Physical, only: tfrz, denh2o, denice, cpliq, cpice, hfus
   USE MOD_Namelist, only: DEF_VEG_SNOW, DEF_USE_CoLMDEBUG

   IMPLICIT NONE

   PRIVATE
   PUBLIC :: LEAF_interception_CoLM202x
   PUBLIC :: LEAF_interception_CLM4
   PUBLIC :: LEAF_interception_CLM5
   PUBLIC :: LEAF_interception_NOAHMP
   PUBLIC :: LEAF_interception_MATSIRO
   PUBLIC :: LEAF_interception_VIC
   PUBLIC :: LEAF_interception_JULES

   real(r8), parameter ::  CICE        = 2.094E06  !specific heat capacity of ice (j/m3/k)
   real(r8), parameter ::  bp          = 20.
   real(r8), parameter ::  CWAT        = 4.188E06  !specific heat capacity of water (j/m3/k)
   real(r8), parameter ::  pcoefs(2,2) = reshape((/20.0_r8, 0.206e-8_r8, 0.0001_r8, 0.9999_r8/), (/2,2/))

   ! Tolerance for interception water balance checks [mm]
   ! Used by check_interception_balance subroutine under DEF_USE_CoLMDEBUG
   real(r8), parameter ::  INTERCEPTION_BALANCE_TOL = 1.0e-5_r8

CONTAINS

   SUBROUTINE LEAF_interception_CoLM202x (deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf,&
                                          prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                          ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,pg_snow,&
                                          qintr,qintr_rain,qintr_snow,&
                                          qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)
!DESCRIPTION
!===========
   ! Calculation of interception and drainage of precipitation (under development)
   ! the scheme developed by Zhongwang wei @ SYSU (not finished yet)

!Original Author:
!-------------------
   !---Zhongwang Wei @ SYSU

!References:
!-------------------
   !---Zhong, F., Jiang, S., van Dijk, A.I., Ren, L., Schellekens, J. and Miralles, D.G., 2022.
   !   Revisiting large-scale interception patterns constrained by a synthesis of global experimental
   !   data. Hydrology and Earth System Sciences, 26(21), pp.5647-5667.

   IMPLICIT NONE

   real(r8), intent(in) :: deltim       !seconds in a time step [second]
   real(r8), intent(in) :: dewmx        !maximum dew [mm]
   real(r8), intent(in) :: forc_us      !wind speed
   real(r8), intent(in) :: forc_vs      !wind speed
   real(r8), intent(in) :: chil         !leaf angle distribution factor
   real(r8), intent(in) :: prc_rain     !convective rainfall [mm/s]
   real(r8), intent(in) :: prc_snow     !convective snowfall [mm/s]
   real(r8), intent(in) :: prl_rain     !large-scale rainfall [mm/s]
   real(r8), intent(in) :: prl_snow     !large-scale snowfall [mm/s]
   real(r8), intent(in) :: qflx_irrig_sprinkler ! irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in) :: sigf         !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in) :: lai          !leaf area index [-]
   real(r8), intent(in) :: sai          !stem area index [-]
   real(r8), intent(in) :: tair         !air temperature [K]
   real(r8), intent(in) :: tleaf        !sunlit canopy leaf temperature [K]

   real(r8), intent(inout) :: ldew      !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_snow !depth of water on foliage [mm]
   real(r8), intent(in)    :: z0m       !roughness length
   real(r8), intent(in)    :: hu        !forcing height of U

   real(r8), intent(out) :: pg_rain     !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: pg_snow     !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: qintr       !interception [kg/(m2 s)]
   real(r8), intent(out) :: qintr_rain  !rainfall interception (mm h2o/s)
   real(r8), intent(out) :: qintr_snow  !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   real(r8) :: satcap, lsai, chiv, ppc, ppl, p0, fpi, alpha_rain, pinf
   real(r8) :: tti_rain, tti_snow, tex_rain, tex_snow, vegt, xs
   real(r8) :: ap, cp, aa1, bb1, exrain, arg, w
   real(r8) :: thru_rain, thru_snow, xsc_rain, xsc_snow
   real(r8) :: qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      IF (lai+sai > 1e-6) THEN
         lsai   = lai + sai
         vegt   = lsai
         satcap = dewmx*vegt

         p0  = (prc_rain + prc_snow + prl_rain + prl_snow + qflx_irrig_sprinkler)*deltim
         ppc = (prc_rain+prc_snow)*deltim
         ppl = (prl_rain+prl_snow+qflx_irrig_sprinkler)*deltim

         w = ldew+p0

         IF (tleaf > tfrz) THEN
            xsc_rain = max(0., ldew-satcap)
            xsc_snow = 0.
         ELSE
            xsc_rain = 0.
            xsc_snow = max(0., ldew-satcap)
         ENDIF
         ldew = ldew - (xsc_rain + xsc_snow)

         ap = pcoefs(2,1)
         cp = pcoefs(2,2)

         IF (p0 > 1.e-8) THEN
            ap = ppc/p0 * pcoefs(1,1) + ppl/p0 * pcoefs(2,1)
            cp = ppc/p0 * pcoefs(1,2) + ppl/p0 * pcoefs(2,2)
            !----------------------------------------------------------------------
            !      proportional saturated area (xs) and leaf drainage(tex)
            !-----------------------------------------------------------------------
            chiv = chil
            IF ( abs(chiv) .le. 0.01 ) chiv = 0.01
            aa1 = 0.5 - 0.633 * chiv - 0.33 * chiv * chiv
            bb1 = 0.877 * ( 1. - 2. * aa1 )
            exrain = aa1 + bb1

            ! coefficient of interception
            ! set fraction of potential interception to max 0.25 (Lawrence et al. 2007)
            alpha_rain = 0.25
            fpi = alpha_rain * ( 1.-exp(-exrain*lsai) )
            tti_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * ( 1.-fpi )
            tti_snow = (prc_snow+prl_snow)*deltim * ( 1.-fpi )

            xs = 1.
            IF (p0*fpi>1.e-9) THEN
               arg = (satcap-ldew)/(p0*fpi*ap) - cp/ap
               IF (arg>1.e-9) THEN
                  xs = -1./bp * log( arg )
                  xs = min( xs, 1. )
                  xs = max( xs, 0. )
               ENDIF
            ENDIF

            ! assume no fall down of the intercepted snowfall in a time step drainage
            tex_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * fpi * (ap/bp*(1.-exp(-bp*xs))+cp*xs) &
                     - max(0., (satcap-ldew)) * xs
            tex_rain = max( tex_rain, 0. )
            ! Ensure physical constraint: tex_rain + tti_rain <= total rain input
            tex_rain = min( tex_rain, (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim - tti_rain )
            tex_snow = 0.

            IF (DEF_USE_CoLMDEBUG) THEN
               IF (tex_rain+tex_snow+tti_rain+tti_snow-p0 > 1.e-10) THEN
                  write(6,*) 'tex_ + tti_ > p0 in interception code : '
               ENDIF
            ENDIF

         ELSE
            ! all intercepted by canopy leves for very small precipitation
            tti_rain = 0.
            tti_snow = 0.
            tex_rain = 0.
            tex_snow = 0.
         ENDIF

         !----------------------------------------------------------------------
         !   total throughfall (thru) and store augmentation
         !----------------------------------------------------------------------

         thru_rain = tti_rain + tex_rain
         thru_snow = tti_snow + tex_snow
         pinf = p0 - (thru_rain + thru_snow)
         ldew = ldew + pinf

         IF (DEF_VEG_SNOW) THEN
            IF (tleaf > tfrz) THEN
               ldew_rain = ldew
               ldew_snow = 0._r8
            ELSE
               ldew_rain = 0._r8
               ldew_snow = ldew
            ENDIF
         ENDIF

         pg_rain = (xsc_rain + thru_rain) / deltim
         pg_snow = (xsc_snow + thru_snow) / deltim
         qintr   = pinf / deltim

         qintr_rain = prc_rain + prl_rain + qflx_irrig_sprinkler - thru_rain / deltim
         qintr_snow = prc_snow + prl_snow - thru_snow / deltim

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max(tex_rain, 0._r8) / deltim
            qdrp_snow_tmp = max(tex_snow, 0._r8) / deltim
            xsc_rain_tmp  = xsc_rain / deltim
            xsc_snow_tmp  = xsc_snow / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w = w - ldew - (pg_rain+pg_snow)*deltim
            IF (abs(w) > INTERCEPTION_BALANCE_TOL) THEN
               write(6,*) 'something wrong in interception code : '
               write(6,*) w, ldew, (pg_rain+pg_snow)*deltim, satcap
               CALL abort
            ENDIF

            IF (DEF_VEG_SNOW) THEN
               CALL check_interception_balance('CoLM202x', &
                    ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
                    qintr, qintr_rain, qintr_snow)
            ENDIF
         ENDIF

      ELSE
         ! Release canopy water based on temperature (unified storage scheme)
         IF (ldew > 0.) THEN
            IF (tleaf > tfrz) THEN
               xsc_rain_tmp = ldew / deltim
               pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler + ldew/deltim
               pg_snow = prc_snow + prl_snow
            ELSE
               xsc_snow_tmp = ldew / deltim
               pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler
               pg_snow = prc_snow + prl_snow + ldew/deltim
            ENDIF
         ELSE
            pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler
            pg_snow = prc_snow + prl_snow
         ENDIF

         ldew  = 0.
         ldew_rain  = 0.
         ldew_snow  = 0.
         qintr = 0.
         qintr_rain = 0.
         qintr_snow = 0.
      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_CoLM202x

   SUBROUTINE LEAF_interception_CLM4 (deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf,&
                                       prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                       ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,&
                                       pg_snow,qintr,qintr_rain,qintr_snow,&
                                       qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)
!DESCRIPTION
!===========
   ! Canopy interception following CLM4.5 official implementation
   ! - Interception efficiency: fpi = 0.25*(1-exp(-0.5*LSAI))
   ! - Drainage method: Simple bucket overflow (when storage exceeds capacity)
   ! - Verified against CLM4.5 source code: CTSM-clm4_5_18_r272/src_clm40/biogeophys/Hydrology1Mod.F90

   IMPLICIT NONE

   real(r8), intent(in) :: deltim       !seconds in a time step [second]
   real(r8), intent(in) :: dewmx        !maximum dew [mm]
   real(r8), intent(in) :: forc_us      !wind speed
   real(r8), intent(in) :: forc_vs      !wind speed
   real(r8), intent(in) :: chil         !leaf angle distribution factor
   real(r8), intent(in) :: prc_rain     !convective rainfall [mm/s]
   real(r8), intent(in) :: prc_snow     !convective snowfall [mm/s]
   real(r8), intent(in) :: prl_rain     !large-scale rainfall [mm/s]
   real(r8), intent(in) :: prl_snow     !large-scale snowfall [mm/s]
   real(r8), intent(in) :: qflx_irrig_sprinkler !irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in) :: sigf         !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in) :: lai          !leaf area index [-]
   real(r8), intent(in) :: sai          !stem area index [-]
   real(r8), intent(in) :: tair         !air temperature [K]
   real(r8), intent(in) :: tleaf        !sunlit canopy leaf temperature [K]

   real(r8), intent(inout) :: ldew      !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_snow !depth of water on foliage [mm]
   real(r8), intent(in)    :: z0m       !roughness length
   real(r8), intent(in)    :: hu        !forcing height of U

   real(r8), intent(out) :: pg_rain     !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: pg_snow     !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: qintr       !interception [kg/(m2 s)]
   real(r8), intent(out) :: qintr_rain  !rainfall interception (mm h2o/s)
   real(r8), intent(out) :: qintr_snow  !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   real(r8) :: lsai, vegt, satcap, p0, ppc, ppl, w, xsc_rain, xsc_snow
   real(r8) :: exrain, alpha_rain, fpi, tti_rain, tti_snow, tex_rain, tex_snow
   real(r8) :: thru_rain, thru_snow, pinf
   real(r8) :: qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      IF (lai+sai > 1e-6) THEN
         lsai   = lai + sai
         vegt   = lsai
         satcap = dewmx*vegt

         p0  = (prc_rain + prc_snow + prl_rain + prl_snow + qflx_irrig_sprinkler)*deltim
         ppc = (prc_rain+prc_snow)*deltim
         ppl = (prl_rain+prl_snow+qflx_irrig_sprinkler)*deltim

         w = ldew+p0

         IF (tleaf > tfrz) THEN
            xsc_rain = max(0., ldew-satcap)
            xsc_snow = 0.
         ELSE
            xsc_rain = 0.
            xsc_snow = max(0., ldew-satcap)
         ENDIF

         ldew = ldew - (xsc_rain + xsc_snow)

         IF (p0 > 1.e-8) THEN
            exrain =0.5
            ! coefficient of interception
            ! set fraction of potential interception to max 0.25 (Lawrence et al. 2007)
            alpha_rain = 0.25
            fpi = alpha_rain * ( 1.-exp(-exrain*lsai) )
            tti_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * ( 1.-fpi )
            tti_snow = (prc_snow+prl_snow)*deltim * ( 1.-fpi )

            ! assume no fall down of the intercepted snowfall in a time step
            ! drainage
            tex_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * fpi + ldew - satcap
            tex_rain = max(tex_rain, 0. )
            ! Ensure physical constraint: tex_rain + tti_rain <= total rain input
            tex_rain = min( tex_rain, (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim - tti_rain )
            tex_snow = 0.

            IF (DEF_USE_CoLMDEBUG) THEN
               IF (tex_rain+tex_snow+tti_rain+tti_snow-p0 > 1.e-10) THEN
                  write(6,*) 'tex_ + tti_ > p0 in interception code : '
               ENDIF
            ENDIF

         ELSE
            ! all intercepted by canopy leaves for very small precipitation
            tti_rain = 0.
            tti_snow = 0.
            tex_rain = 0.
            tex_snow = 0.
         ENDIF

         !----------------------------------------------------------------------
         !   total throughfall (thru) and store augmentation
         !----------------------------------------------------------------------
         thru_rain = tti_rain + tex_rain
         thru_snow = tti_snow + tex_snow
         pinf = p0 - (thru_rain + thru_snow)
         ldew = ldew + pinf

         IF (DEF_VEG_SNOW) THEN
            IF (tleaf > tfrz) THEN
               ldew_rain = ldew
               ldew_snow = 0._r8
            ELSE
               ldew_rain = 0._r8
               ldew_snow = ldew
            ENDIF
         ENDIF

         pg_rain = (xsc_rain + thru_rain) / deltim
         pg_snow = (xsc_snow + thru_snow) / deltim
         qintr   = pinf / deltim

         qintr_rain = prc_rain + prl_rain + qflx_irrig_sprinkler - thru_rain / deltim
         qintr_snow = prc_snow + prl_snow - thru_snow / deltim

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max(tex_rain, 0._r8) / deltim
            qdrp_snow_tmp = max(tex_snow, 0._r8) / deltim
            xsc_rain_tmp  = xsc_rain / deltim
            xsc_snow_tmp  = xsc_snow / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w = w - ldew - (pg_rain+pg_snow)*deltim
            IF (abs(w) > INTERCEPTION_BALANCE_TOL) THEN
               write(6,*) 'something wrong in interception code : '
               write(6,*) w, ldew, (pg_rain+pg_snow)*deltim, satcap
               CALL abort
            ENDIF
         ENDIF

      ELSE
         IF (ldew > 0.) THEN
            IF (tleaf > tfrz) THEN
               xsc_rain_tmp = ldew / deltim
               pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler + ldew/deltim
               pg_snow = prc_snow + prl_snow
            ELSE
               xsc_snow_tmp = ldew / deltim
               pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler
               pg_snow = prc_snow + prl_snow + ldew/deltim
            ENDIF
         ELSE
            pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler
            pg_snow = prc_snow + prl_snow
         ENDIF

         ldew  = 0.
         ldew_rain  = 0.
         ldew_snow  = 0.
         qintr = 0.
         qintr_rain = 0.
         qintr_snow = 0.
      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_CLM4

   SUBROUTINE LEAF_interception_CLM5 (deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf,&
                                    prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                    ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,pg_snow,&
                                    qintr,qintr_rain,qintr_snow,&
                                    qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)

!DESCRIPTION
!===========
   ! Canopy interception following CLM5.0 official implementation
   ! - Separate treatment for rain and snow interception
   ! - Rain interception: fpi = tanh(LSAI)
   ! - Snow interception: fpi = 1-exp(-0.5*LSAI)
   ! - Liquid water capacity: 0.1*(LAI+SAI) mm
   ! - Snow capacity: 6.0*(LAI+SAI) mm
   ! - Simple bucket overflow drainage based on temperature
   ! - Snow unloading due to wind and temperature

   IMPLICIT NONE

   real(r8), intent(in) :: deltim       !seconds in a time step [second]
   real(r8), intent(in) :: dewmx        !maximum dew [mm]
   real(r8), intent(in) :: forc_us      !wind speed
   real(r8), intent(in) :: forc_vs      !wind speed
   real(r8), intent(in) :: chil         !leaf angle distribution factor
   real(r8), intent(in) :: prc_rain     !convective rainfall [mm/s]
   real(r8), intent(in) :: prc_snow     !convective snowfall [mm/s]
   real(r8), intent(in) :: prl_rain     !large-scale rainfall [mm/s]
   real(r8), intent(in) :: prl_snow     !large-scale snowfall [mm/s]
   real(r8), intent(in) :: qflx_irrig_sprinkler !irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in) :: sigf         !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in) :: lai          !leaf area index [-]
   real(r8), intent(in) :: sai          !stem area index [-]
   real(r8), intent(in) :: tair         !air temperature [K]
   real(r8), intent(in) :: tleaf        !sunlit canopy leaf temperature [K]

   real(r8), intent(inout) :: ldew      !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_snow !depth of water on foliage [mm]
   real(r8), intent(in)    :: z0m       !roughness length
   real(r8), intent(in)    :: hu        !forcing height of U

   real(r8), intent(out) :: pg_rain     !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: pg_snow     !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: qintr       !interception [kg/(m2 s)]
   real(r8), intent(out) :: qintr_rain  !rainfall interception (mm h2o/s)
   real(r8), intent(out) :: qintr_snow  !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   real(r8) :: xsnorun, xliqrun, qflx_prec_intr_rain, qflx_prec_intr_snow
   real(r8) :: lsai, vegt, p0, w, satcap_rain, satcap_snow
   real(r8) :: alpha_rain, alpha_snow, fpi_rain, fpi_snow, tti_rain, tti_snow
   real(r8) :: tex_rain, tex_snow, unl_snow, U10, unl_snow_temp, unl_snow_wind
   real(r8) :: thru_rain, thru_snow
   real(r8) :: qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      IF (lai+sai > 1e-6) THEN
         lsai   = lai + sai
         vegt   = lsai
         p0  = (prc_rain + prc_snow + prl_rain + prl_snow + qflx_irrig_sprinkler)*deltim

         ! Ensure ldew is consistent with components at entry
         ldew = ldew_rain + ldew_snow

         w = ldew+p0  ! For mass balance check

         ! Canopy capacity - CLM5 official values
         satcap_rain = dewmx*vegt        ! liquid water capacity = 0.1*(LAI+SAI)
         satcap_snow = satcap_rain*60.0  ! snow capacity = 6.0*(LAI+SAI)

         IF(p0 > 1.e-8) THEN
            alpha_rain = 1.0
            alpha_snow = 1.0
            fpi_rain   = alpha_rain * tanh(lsai)
            fpi_snow   = alpha_snow * ( 1.-exp(-0.5*lsai) )

            tti_rain   = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * ( 1.-fpi_rain )
            tti_snow   = (prc_snow+prl_snow)*deltim * ( 1.-fpi_snow )

            qflx_prec_intr_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * fpi_rain
            qflx_prec_intr_snow = (prc_snow+prl_snow)*deltim * fpi_snow

            ldew_rain = max(0., ldew_rain + qflx_prec_intr_rain)
            ldew_snow = max(0., ldew_snow + qflx_prec_intr_snow)

            tex_rain = 0.
            tex_snow = 0.
            unl_snow = 0.

            ! Snow unloading due to wind and temperature
            IF(ldew_snow > 1.e-8) THEN
               U10           =  sqrt(forc_us*forc_us+forc_vs*forc_vs)
               unl_snow_temp =  ldew_snow*(tleaf-tfrz)/(1.87*1.e5)
               unl_snow_temp =  max(unl_snow_temp,0.0)
               unl_snow_wind =  U10*ldew_snow/(1.56*1.e5)
               unl_snow_wind =  max(unl_snow_wind,0.0)
               unl_snow      =  unl_snow_temp+unl_snow_wind
               unl_snow      =  min(unl_snow,ldew_snow)
               ldew_snow     = ldew_snow - unl_snow
            ENDIF

            ! Simple bucket overflow drainage
            IF (tleaf > tfrz) THEN
               xliqrun = max(0., (ldew_rain - satcap_rain)/deltim)
               IF (xliqrun > 0.) THEN
                  tex_rain = xliqrun * deltim
                  ldew_rain = satcap_rain
               ENDIF
            ELSE
               xsnorun = max(0., (ldew_snow - satcap_snow)/deltim)
               IF (xsnorun > 0.) THEN
                  tex_snow = xsnorun * deltim
                  ldew_snow = satcap_snow
               ENDIF
            ENDIF

         ELSE
            tti_rain = 0.
            tti_snow = 0.
            tex_rain = 0.
            tex_snow = 0.
            unl_snow = 0.
         ENDIF

         !----------------------------------------------------------------------
         !   Total water reaching ground and interception
         !----------------------------------------------------------------------
         thru_rain = tti_rain + tex_rain
         thru_snow = tti_snow + tex_snow + unl_snow
         ldew      = ldew_rain + ldew_snow

         pg_rain = thru_rain / deltim
         pg_snow = thru_snow / deltim
         qintr   = (p0 - thru_rain - thru_snow) / deltim
         qintr_rain = (prc_rain + prl_rain + qflx_irrig_sprinkler) - thru_rain / deltim
         qintr_snow = (prc_snow + prl_snow) - thru_snow / deltim

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max(tex_rain, 0._r8) / deltim
            qdrp_snow_tmp = max(tex_snow + unl_snow, 0._r8) / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w = w - ldew - (pg_rain+pg_snow)*deltim
            IF (abs(w) > INTERCEPTION_BALANCE_TOL) THEN
               write(6,*) 'Mass balance error in CLM5 interception:'
               write(6,*) 'Error:', w, 'ldew:', ldew, 'outflow:', (pg_rain+pg_snow)*deltim
               write(6,*) 'satcap_rain:', satcap_rain, 'satcap_snow:', satcap_snow
               CALL abort
            ENDIF

            CALL check_interception_balance('CLM5', &
                 ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
                 qintr, qintr_rain, qintr_snow)
         ENDIF

      ELSE
         IF (deltim > 0._r8) THEN
            xsc_rain_tmp = ldew_rain / deltim
            xsc_snow_tmp = ldew_snow / deltim
         ENDIF
         pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler + ldew_rain/deltim
         pg_snow = prc_snow + prl_snow + ldew_snow/deltim

         ldew       = 0.
         ldew_rain  = 0.
         ldew_snow  = 0.
         qintr      = 0.
         qintr_rain = 0.
         qintr_snow = 0.
      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_CLM5

   SUBROUTINE LEAF_interception_NOAHMP(deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf, &
                                       prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                       ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,pg_snow,qintr,qintr_rain,qintr_snow,&
                                       qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)
!DESCRIPTION
!===========
   ! Interception and drainage of precipitation
   ! the treatment are modified from Noah-MP 5.0

   IMPLICIT NONE

   real(r8), intent(in)    :: deltim     !seconds in a time step [second]
   real(r8), intent(in)    :: dewmx      !maximum dew [mm]
   real(r8), intent(in)    :: forc_us    !wind speed
   real(r8), intent(in)    :: forc_vs    !wind speed
   real(r8), intent(in)    :: chil       !leaf angle distribution factor
   real(r8), intent(in)    :: prc_rain   !convective rainfall [mm/s]
   real(r8), intent(in)    :: prc_snow   !convective snowfall [mm/s]
   real(r8), intent(in)    :: prl_rain   !large-scale rainfall [mm/s]
   real(r8), intent(in)    :: prl_snow   !large-scale snowfall [mm/s]
   real(r8), intent(in)    :: qflx_irrig_sprinkler !irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in)    :: sigf       !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in)    :: lai        !leaf area index [-]
   real(r8), intent(in)    :: sai        !stem area index [-]
   real(r8), intent(in)    :: tair       !air temperature [K]
   real(r8), intent(inout) :: tleaf      !sunlit canopy leaf temperature [K]

   real(r8), intent(inout) :: ldew       !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain  !depth of liquid on foliage [mm]
   real(r8), intent(inout) :: ldew_snow  !depth of solid (frozen) on foliage [mm]
   real(r8), intent(in)    :: z0m        !roughness length
   real(r8), intent(in)    :: hu         !forcing height of U

   real(r8), intent(out)   :: pg_rain    !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out)   :: pg_snow    !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out)   :: qintr      !interception [kg/(m2 s)]
   real(r8), intent(out)   :: qintr_rain !rainfall interception (mm h2o/s)
   real(r8), intent(out)   :: qintr_snow !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   ! Local variables
   real(r8) :: PrecipAreaFrac, BDFALL
   real(r8) :: lsai, vegt, fvegc, satcap_rain, satcap_snow
   real(r8) :: p0, ppc, ppl, w, xsc_rain, xsc_snow
   real(r8) :: FT, FV, ICEDRIP, ldew_smelt, ldew_frzc
   real(r8) :: tti_rain, tti_snow, int_rain, int_snow, tex_rain, tex_snow
   real(r8) :: thru_rain, thru_snow, pinf
   real(r8) :: qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      IF (lai+sai > 1e-6) THEN
         lsai   = lai + sai
         vegt   = lsai
         fvegc=max(0.05,1.0-exp(-0.52*lsai))

         satcap_rain = fvegc * dewmx*vegt
         BDFALL      = 67.92+51.25*EXP(MIN(2.5,(tleaf-273.15))/2.59)
         satcap_snow = fvegc * 6.6*(0.27+46./BDFALL) * lsai
         satcap_snow = max(0.0,satcap_snow)

         p0  = MAX(0.0_r8, prc_rain + prc_snow + prl_rain + prl_snow + qflx_irrig_sprinkler) * deltim
         ppc = MAX(0.0_r8, prc_rain + prc_snow) * deltim
         ppl = MAX(0.0_r8, p0 - ppc)

         IF (p0 > 1.e-8) THEN
            PrecipAreaFrac = (0.1*ppc + 1.0*ppl) / p0
            PrecipAreaFrac = max(0.1, min(1.0, PrecipAreaFrac))
         ELSE
            PrecipAreaFrac = 1.0
         ENDIF

         ldew = ldew_rain + ldew_snow

         w   = ldew+p0

         xsc_rain    = 0.0
         xsc_snow    = 0.0

         !snow unloading
         IF (ldew_snow>1.e-8) THEN
            FT = MAX(0.0,(tair - 270.15) / 1.87E5)
            FV = SQRT(forc_us*forc_us + forc_vs*forc_vs) / 1.56E5
            ICEDRIP = MAX(0.,ldew_snow) * (FV+FT)
            ICEDRIP = MIN(ICEDRIP,ldew_snow)
            xsc_snow      =  xsc_snow+ICEDRIP
            ldew_snow     =  ldew_snow - ICEDRIP
         ENDIF

         ! phase change and excess !
         IF (tleaf > tfrz) THEN
            IF (ldew_snow>1.e-8) THEN
               ldew_smelt = MIN(ldew_snow,(tleaf-tfrz)*CICE*ldew_snow/DENICE/(HFUS))
               ldew_smelt = MAX(ldew_smelt,0.0)
               ldew_snow  = ldew_snow-ldew_smelt
               ldew_rain  = ldew_rain+ldew_smelt
               xsc_rain   = xsc_rain + MAX(0., ldew_rain-satcap_rain)
               ldew_rain  = ldew_rain - MAX(0., ldew_rain-satcap_rain)
            ENDIF
         ELSE
            IF (ldew_rain>1.e-8) THEN
               ldew_frzc  = MIN(ldew_rain,(tfrz-tleaf)*CWAT*ldew_rain/DENH2O/(HFUS))
               ldew_frzc  = MAX(ldew_frzc,0.0)
               ldew_snow  = ldew_snow+ldew_frzc
               ldew_rain  = ldew_rain-ldew_frzc
               xsc_snow   = xsc_snow + MAX(0., ldew_snow-satcap_snow)
               ldew_snow  = ldew_snow - MAX(0., ldew_snow-satcap_snow)
            ENDIF
         ENDIF
         ldew = ldew_rain + ldew_snow

         IF (p0 > 1.e-8) THEN

            tti_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim * ( 1.-fvegc )
            tti_snow = (prc_snow+prl_snow)*deltim * ( 1.-fvegc )

            int_rain = fvegc * (prc_rain+prl_rain+qflx_irrig_sprinkler) * PrecipAreaFrac
            int_rain = min(int_rain, (satcap_rain-ldew_rain)/deltim * &
                          (1.0-exp(-(prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim/satcap_rain)))
            int_rain = max(0., int_rain)

            int_snow = fvegc * (prc_snow+prl_snow) * PrecipAreaFrac
            int_snow = min(int_snow, (satcap_snow-ldew_snow)/deltim * &
                          (1.0-exp(-(prc_snow+prl_snow)*deltim/satcap_snow)))
            int_snow = max(0., int_snow)

            tex_rain = (prc_rain+prl_rain+qflx_irrig_sprinkler)*fvegc*deltim  - int_rain*deltim
            tex_snow = (prc_snow+prl_snow)*fvegc*deltim - int_snow*deltim
            IF (DEF_USE_CoLMDEBUG) THEN
               IF (tex_rain+tex_snow+tti_rain+tti_snow-p0 > 1.e-10) THEN
                  write(6,*) 'tex_ + tti_ > p0 in interception code : '
               ENDIF
            ENDIF
         ELSE
            tti_rain = 0.
            tti_snow = 0.
            tex_rain = 0.
            tex_snow = 0.
         ENDIF

         !----------------------------------------------------------------------
         !   total throughfall (thru) and store augmentation
         !----------------------------------------------------------------------

         thru_rain = tti_rain + tex_rain
         thru_snow = tti_snow + tex_snow
         pinf = p0 - (thru_rain + thru_snow)

         ldew_rain = ldew_rain + (prc_rain+prl_rain+qflx_irrig_sprinkler)*deltim - thru_rain
         ldew_snow = ldew_snow + (prc_snow+prl_snow)*deltim - thru_snow
         ldew = ldew_rain + ldew_snow

         pg_rain = (xsc_rain + thru_rain) / deltim
         pg_snow = (xsc_snow + thru_snow) / deltim
         qintr   = pinf / deltim

         qintr_rain = prc_rain + prl_rain + qflx_irrig_sprinkler - thru_rain / deltim
         qintr_snow = prc_snow + prl_snow - thru_snow / deltim

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max(tex_rain, 0._r8) / deltim
            qdrp_snow_tmp = max(tex_snow, 0._r8) / deltim
            xsc_rain_tmp  = xsc_rain / deltim
            xsc_snow_tmp  = xsc_snow / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w = w - ldew - (pg_rain+pg_snow)*deltim
            IF (abs(w) > INTERCEPTION_BALANCE_TOL) THEN
               write(6,*) 'something wrong in interception code : '
               write(6,*) w, ldew, (pg_rain+pg_snow)*deltim
               CALL abort
            ENDIF

            CALL check_interception_balance('NoahMP', &
                 ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
                 qintr, qintr_rain, qintr_snow)
         ENDIF

      ELSE
         IF (deltim > 0._r8) THEN
            xsc_rain_tmp = ldew_rain / deltim
            xsc_snow_tmp = ldew_snow / deltim
         ENDIF
         pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler + ldew_rain/deltim
         pg_snow = prc_snow + prl_snow + ldew_snow/deltim

         ldew      = 0.
         ldew_rain = 0.
         ldew_snow = 0.
         qintr = 0.
         qintr_rain = 0.
         qintr_snow = 0.

      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_NOAHMP


   SUBROUTINE LEAF_interception_MATSIRO (deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf, &
                                         prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                         ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,pg_snow,qintr,&
                                         qintr_rain,qintr_snow,&
                                         qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)
!DESCRIPTION
!===========
   ! Interception and drainage of precipitation
   ! the treatment are modified from MATSIRO 6 (under development)

   IMPLICIT NONE

   real(r8), intent(in) :: deltim       !seconds in a time step [second]
   real(r8), intent(in) :: dewmx        !maximum dew [mm]
   real(r8), intent(in) :: forc_us      !wind speed
   real(r8), intent(in) :: forc_vs      !wind speed
   real(r8), intent(in) :: chil         !leaf angle distribution factor
   real(r8), intent(in) :: prc_rain     !convective rainfall [mm/s]
   real(r8), intent(in) :: prc_snow     !convective snowfall [mm/s]
   real(r8), intent(in) :: prl_rain     !large-scale rainfall [mm/s]
   real(r8), intent(in) :: prl_snow     !large-scale snowfall [mm/s]
   real(r8), intent(in) :: qflx_irrig_sprinkler !irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in) :: sigf         !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in) :: lai          !leaf area index [-]
   real(r8), intent(in) :: sai          !stem area index [-]
   real(r8), intent(in) :: tair         !air temperature [K]
   real(r8), intent(inout) :: tleaf     !sunlit canopy leaf temperature [K]

   real(r8), intent(inout) :: ldew      !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain !depth of liquid on foliage [mm]
   real(r8), intent(inout) :: ldew_snow !depth of solid (frozen) on foliage [mm]
   real(r8), intent(in)    :: z0m       !roughness length
   real(r8), intent(in)    :: hu        !forcing height of U

   real(r8), intent(out) :: pg_rain     !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: pg_snow     !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: qintr       !interception [kg/(m2 s)]
   real(r8), intent(out) :: qintr_rain  !rainfall interception (mm h2o/s)
   real(r8), intent(out) :: qintr_snow  !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   !local
   real(r8) :: Ac, dewmx_MATSIRO, ldew_rain_s, ldew_snow_s, ldew_rain_n, ldew_snow_n
   real(r8) :: tex_rain_n, tex_rain_s, tex_snow_n, tex_snow_s, tti_rain_n, tti_rain_s, tti_snow_n, tti_snow_s
   real(r8) :: lsai, vegt, p0, ppc, ppl, satcap_rain, satcap_snow, w, xsc_rain, xsc_snow
   real(r8) :: ldew_smelt, ldew_frzc, fpi_rain, fpi_snow, tti_rain, tti_snow, tex_rain, tex_snow
   real(r8) :: thru_rain, thru_snow, pinf
   real(r8) :: qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      !the canopy water capacity per leaf area index is set to 0.2mm
      dewmx_MATSIRO = 0.2
      !the fraction of the convective precipitation area is assumed to be uniform (0.1)
      Ac            = 0.1

      IF (lai+sai > 1e-6) THEN
         lsai   = lai + sai
         vegt   = lsai
         p0  = MAX(0.0_r8, prc_rain + prc_snow + prl_rain + prl_snow + qflx_irrig_sprinkler) * deltim
         ppc = MAX(0.0_r8, prc_rain + prc_snow) * deltim
         ppl = MAX(0.0_r8, p0 - ppc)

         satcap_rain = dewmx_MATSIRO*vegt
         satcap_snow = dewmx_MATSIRO*vegt

         ldew = ldew_rain + ldew_snow

         w = ldew+p0

         xsc_rain = max(0., ldew_rain-satcap_rain)
         xsc_snow = max(0., ldew_snow-satcap_snow)

         ldew_rain     = ldew_rain-xsc_rain
         ldew_snow     = ldew_snow-xsc_snow
         ! phase change and excess !
         IF (tleaf > tfrz) THEN
            IF (ldew_snow>1.e-8) THEN
               ldew_smelt = MIN(ldew_snow,(tleaf-tfrz)*CICE*ldew_snow/DENICE/(HFUS))
               ldew_smelt = MAX(ldew_smelt,0.0)
               ldew_snow  = ldew_snow-ldew_smelt
               ldew_rain  = ldew_rain+ldew_smelt
               xsc_rain   = xsc_rain + MAX(0., ldew_rain-satcap_rain)
               ldew_rain  = ldew_rain - MAX(0., ldew_rain-satcap_rain)
            ENDIF
         ELSE
            IF (ldew_rain>1.e-8) THEN
               ldew_frzc  = MIN(ldew_rain,(tfrz-tleaf)*CWAT*ldew_rain/DENH2O/(HFUS))
               ldew_frzc  = MAX(ldew_frzc,0.0)
               ldew_snow  = ldew_snow+ldew_frzc
               ldew_rain  = ldew_rain-ldew_frzc
               xsc_snow   = xsc_snow  + MAX(0., ldew_snow-satcap_snow)
               ldew_snow  = ldew_snow - MAX(0., ldew_snow-satcap_snow)
            ENDIF
         ENDIF
         ldew = ldew_rain + ldew_snow

         IF (p0 > 1.e-8) THEN
            fpi_rain  = min(1.0, lai+sai)
            fpi_snow  = min(1.0, lai+sai)

            !-----------------------------------------------------------------------
            ! Storm area
            !-----------------------------------------------------------------------
            ldew_rain_s = ldew_rain + ((prl_rain+qflx_irrig_sprinkler) * fpi_rain + prc_rain * fpi_rain / Ac)  * deltim
            ldew_snow_s = ldew_snow + (prl_snow * fpi_snow + prc_snow * fpi_snow / Ac)  * deltim
            !
            tti_rain_s  = (prl_rain+qflx_irrig_sprinkler + prc_rain/Ac) * (1.d0-fpi_rain) * deltim
            tti_snow_s  = (prl_snow + prc_snow/Ac) * (1.d0-fpi_snow) * deltim

            tex_rain_s  = max(ldew_rain_s - satcap_rain, 0.d0) + (1.14d-11)*1000.*deltim*exp(min(50.0d0, min(ldew_rain_s,satcap_rain)/1000.* 3.7d3))
            tex_rain_s  = min(tex_rain_s, ldew_rain_s)
            ldew_rain_s = ldew_rain_s - tex_rain_s

            tex_snow_s  = max(ldew_snow_s - satcap_snow, 0.d0) + (1.14d-11)*1000.*deltim*exp(min(50.0d0, min(ldew_snow_s,satcap_snow)/1000.0* 3.7d3))
            tex_snow_s  = min(tex_snow_s, ldew_snow_s)
            ldew_snow_s = ldew_snow_s - tex_snow_s

            !-------------------------------------------------------------------------
            ! Non-storm area
            !-------------------------------------------------------------------------
            ldew_rain_n = ldew_rain + (prl_rain+qflx_irrig_sprinkler) * fpi_rain  * deltim
            ldew_snow_n = ldew_snow + prl_snow * fpi_snow  * deltim

            tti_rain_n  = (prl_rain+qflx_irrig_sprinkler) * (1.d0-fpi_rain) * deltim
            tti_snow_n  = (prl_snow) * (1.d0-fpi_snow) * deltim

            tex_rain_n  = max(ldew_rain_n  - satcap_rain, 0.d0) + (1.14d-11)*1000.*deltim*exp(min(50.0d0, min(ldew_rain_n,satcap_rain)/1000.* 3.7d3))
            tex_rain_n  = min(tex_rain_n, ldew_rain_n)
            ldew_rain_n = ldew_rain_n - tex_rain_n

            tex_snow_n  =  max(ldew_snow_n - satcap_snow, 0.d0) + (1.14d-11)*1000.*deltim*exp(min(50.0d0, min(ldew_snow_n,satcap_snow)/1000.* 3.7d3))
            tex_snow_n  =  min(tex_snow_n, ldew_snow_n)
            ldew_snow_n =  ldew_snow_n - tex_snow_n
            !-------------------------------------------------------------------------
            ! Average
            !-------------------------------------------------------------------------
            ldew_rain = ldew_rain_n + (ldew_rain_s - ldew_rain_n) * Ac
            ldew_snow = ldew_snow_n + (ldew_snow_s - ldew_snow_n) * Ac
            ldew_rain = max(0.0,ldew_rain)
            ldew_snow = max(0.0,ldew_snow)

            tti_rain  = tti_rain_n*(1-Ac)+tti_rain_s*Ac
            tti_snow  = tti_snow_n+(tti_snow_s-tti_snow_n) * Ac
            tti_rain  = max(0.0,tti_rain)
            tti_snow  = max(0.0,tti_snow)

            tex_rain  = tex_rain_n+(tex_rain_s-tex_rain_n)*Ac
            tex_snow  = tex_snow_n+(tex_snow_s-tex_snow_n)*Ac
            tex_rain  = max(0.0,tex_rain)
            tex_snow  = max(0.0,tex_snow)

         ELSE
            tti_rain = 0.
            tti_snow = 0.
            tex_rain = 0.
            tex_snow = 0.
         ENDIF

         !----------------------------------------------------------------------
         !   total throughfall (thru) and store augmentation
         !----------------------------------------------------------------------

         thru_rain = tti_rain + tex_rain
         thru_snow = tti_snow + tex_snow
         pinf = p0 - (thru_rain + thru_snow)

         ldew = ldew_rain + ldew_snow

         pg_rain = (xsc_rain + thru_rain) / deltim
         pg_snow = (xsc_snow + thru_snow) / deltim
         qintr   = pinf / deltim

         qintr_rain = prc_rain + prl_rain + qflx_irrig_sprinkler - thru_rain / deltim
         qintr_snow = prc_snow + prl_snow - thru_snow / deltim

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max(tex_rain, 0._r8) / deltim
            qdrp_snow_tmp = max(tex_snow, 0._r8) / deltim
            xsc_rain_tmp  = xsc_rain / deltim
            xsc_snow_tmp  = xsc_snow / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w = w - ldew - (pg_rain+pg_snow)*deltim
            IF (abs(w) > INTERCEPTION_BALANCE_TOL) THEN
               write(6,*) 'something wrong in interception code : '
               write(6,*) w, ldew, (pg_rain+pg_snow)*deltim
               CALL abort
            ENDIF

            CALL check_interception_balance('MATSIRO', &
                 ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
                 qintr, qintr_rain, qintr_snow)
         ENDIF

      ELSE
         IF (deltim > 0._r8) THEN
            xsc_rain_tmp = ldew_rain / deltim
            xsc_snow_tmp = ldew_snow / deltim
         ENDIF
         pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler + ldew_rain/deltim
         pg_snow = prc_snow + prl_snow + ldew_snow/deltim

         ldew       = 0.
         ldew_rain  = 0.
         ldew_snow  = 0.
         qintr      = 0.
         qintr_rain = 0.
         qintr_snow = 0.
      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_MATSIRO

   SUBROUTINE LEAF_interception_VIC (deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf, &
                                       prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                       ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,&
                                       pg_snow,qintr,qintr_rain,qintr_snow,&
                                       qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)
!DESCRIPTION
!===========
   ! Calculation of interception and drainage of precipitation
   ! the treatment are based on VIC 5.0 (under development)

   IMPLICIT NONE

   real(r8), intent(in) :: deltim       !seconds in a time step [second]
   real(r8), intent(in) :: dewmx        !maximum dew [mm]
   real(r8), intent(in) :: forc_us      !wind speed
   real(r8), intent(in) :: forc_vs      !wind speed
   real(r8), intent(in) :: chil         !leaf angle distribution factor
   real(r8), intent(in) :: prc_rain     !convective rainfall [mm/s]
   real(r8), intent(in) :: prc_snow     !convective snowfall [mm/s]
   real(r8), intent(in) :: prl_rain     !large-scale rainfall [mm/s]
   real(r8), intent(in) :: prl_snow     !large-scale snowfall [mm/s]
   real(r8), intent(in) :: qflx_irrig_sprinkler !irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in) :: sigf         !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in) :: lai          !leaf area index [-]
   real(r8), intent(in) :: sai          !stem area index [-]
   real(r8), intent(in) :: tair         !air temperature [K]
   real(r8), intent(inout) :: tleaf     !sunlit canopy leaf temperature [K]

   real(r8), intent(inout) :: ldew      !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain !depth of liquid on foliage [mm]
   real(r8), intent(inout) :: ldew_snow !depth of solid (frozen) on foliage [mm]
   real(r8), intent(in) :: z0m          !roughness length
   real(r8), intent(in) :: hu           !forcing height of U

   real(r8), intent(out) :: pg_rain     !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: pg_snow     !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out) :: qintr       !interception [kg/(m2 s)]
   real(r8), intent(out) :: qintr_rain  !rainfall interception (mm h2o/s)
   real(r8), intent(out) :: qintr_snow  !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   real(r8) :: Imax1, Lr, Snow, Rain, DeltaSnowInt, Wind, BlownSnow, sigf_safe
   real(r8) :: MaxInt, Overload, IntRainFract, IntSnowFract, ldew_smelt, ldew_frzc, MaxWaterInt
   real(r8) :: lsai, satcap_rain, satcap_snow, p0, ppc, ppl, w, xsc_rain, xsc_snow
   real(r8) :: tti_rain, tti_snow, tex_rain, tex_snow, thru_rain, thru_snow, pinf
   real(r8) :: extra_rain_drain, qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      IF (lai+sai > 1e-6 .and. sigf > 1.e-6) THEN
         lsai = lai + sai

         ldew = ldew_rain + ldew_snow

         sigf_safe = max(sigf, 0.01)
         ldew_rain = ldew_rain / sigf_safe
         ldew_snow = ldew_snow / sigf_safe

         Imax1=4.0*lsai*0.0005 *1000.0 ! in mm
         MaxInt=0.1*lsai
         ! Preserved verbatim from upstream MOD_LeafInterception_Extended.F90
         ! (upstream compares Kelvin tair against -272.15)
         IF (tair>-272.15) THEN
            Lr=4.0
         ELSEIF (tair<=-272.15 .and. tair>=-270.15) THEN
            Lr=1.5*(tair-273.15)+5.5
         ELSE
            Lr=1.0
         ENDIF

         satcap_snow=0.0005 *Lr *lsai * 1000.0  ! in mm
         satcap_rain = 0.035 * ldew_snow + MaxInt  ! in mm

         p0  = MAX(0.0_r8, prc_rain + prc_snow + prl_rain + prl_snow + qflx_irrig_sprinkler) * deltim
         ppc = MAX(0.0_r8, prc_rain + prc_snow) * deltim
         ppl = MAX(0.0_r8, p0 - ppc)
         w = ldew+p0

         xsc_rain   = max(0., ldew_rain-satcap_rain)
         xsc_snow   = max(0., ldew_snow-satcap_snow)

         ldew_rain  = ldew_rain-xsc_rain
         ldew_snow  = ldew_snow-xsc_snow
         ! phase change and excess !
         IF (tleaf > tfrz) THEN
            IF (ldew_snow>1.e-8) THEN
               ldew_smelt = MIN(ldew_snow,(tleaf-tfrz)*CICE*ldew_snow/DENICE/(HFUS))
               ldew_smelt = MAX(ldew_smelt,0.0)
               ldew_snow  = ldew_snow-ldew_smelt
               ldew_rain  = ldew_rain+ldew_smelt
               xsc_rain   = xsc_rain  + MAX(0., ldew_rain-satcap_rain)
               ldew_rain  = ldew_rain - MAX(0., ldew_rain-satcap_rain)
            ENDIF
         ELSE
            IF (ldew_rain>1.e-8) THEN
               ldew_frzc  = MIN(ldew_rain,(tfrz-tleaf)*CWAT*ldew_rain/DENH2O/(HFUS))
               ldew_frzc  = MAX(ldew_frzc,0.0)
               ldew_snow  = ldew_snow+ldew_frzc
               ldew_rain  = ldew_rain-ldew_frzc
               xsc_snow   = xsc_snow  + MAX(0., ldew_snow-satcap_snow)
               ldew_snow  = ldew_snow - MAX(0., ldew_snow-satcap_snow)
            ENDIF
         ENDIF

         IF (p0 > 1.e-8) THEN
            Snow = (prc_snow+prl_snow)*deltim
            IF (satcap_snow > 1.e-6 .and. Snow > 1.e-8) THEN
               DeltaSnowInt = (1.0 - ldew_snow/satcap_snow) * Snow
               IF (DeltaSnowInt + ldew_snow > satcap_snow) THEN
                  DeltaSnowInt = satcap_snow - ldew_snow
               ENDIF
               IF (DeltaSnowInt < 0.0) THEN
                  DeltaSnowInt = 0.0
               ENDIF
            ELSE
               DeltaSnowInt = 0.0
            ENDIF

            tti_snow = (Snow - DeltaSnowInt) * sigf_safe + Snow * (1.0 - sigf_safe)
            ldew_snow = ldew_snow + DeltaSnowInt

            Rain = (prc_rain+prl_rain+ qflx_irrig_sprinkler)*deltim
            MaxWaterInt = satcap_rain

            IF (ldew_rain + Rain <= MaxWaterInt) THEN
               ldew_rain = ldew_rain + Rain
               tti_rain = Rain * (1.0 - sigf_safe)
            ELSE
               tti_rain = (ldew_rain + Rain - MaxWaterInt) * sigf_safe + Rain * (1.0 - sigf_safe)
               ldew_rain = MaxWaterInt
            ENDIF

            tex_rain    = max(0.0,ldew_rain-satcap_rain)
            tex_snow    = max(0.0,ldew_snow-satcap_snow)

            ldew_rain   = ldew_rain - tex_rain
            ldew_snow   = ldew_snow - tex_snow

            Wind= SQRT(forc_us*forc_us + forc_vs*forc_vs)
            IF (tair-273.15<-3.0 .and. Wind> 1.0) THEN
               BlownSnow=(0.2*Wind -0.2)* ldew_snow
               BlownSnow = min(ldew_snow,BlownSnow)
               tex_snow    =  tex_snow  + BlownSnow
               ldew_snow   =  ldew_snow - BlownSnow
            ENDIF

            IF (ldew_rain + ldew_snow > Imax1) THEN
               Overload = (ldew_snow + ldew_rain) - Imax1
               IF (ldew_rain + ldew_snow > 1.e-10) THEN
                  IntRainFract = ldew_rain / (ldew_rain + ldew_snow)
                  IntSnowFract = 1.0 - IntRainFract
               ELSE
                  IntRainFract = 0.5
                  IntSnowFract = 0.5
               ENDIF
               ldew_rain = ldew_rain - Overload * IntRainFract
               ldew_snow = ldew_snow - Overload * IntSnowFract
               tex_rain  = tex_rain  + Overload*IntRainFract
               tex_snow  = tex_snow  + Overload*IntSnowFract
            ENDIF

         ELSE
            tti_rain = 0.
            tti_snow = 0.
            tex_rain = 0.
            tex_snow = 0.
         ENDIF

         thru_rain = tti_rain + tex_rain * sigf_safe
         thru_snow = tti_snow + tex_snow * sigf_safe

         extra_rain_drain = 0._r8
         IF (ldew_snow < 1.e-6 .and. ldew_rain > MaxInt) THEN
            extra_rain_drain = (ldew_rain - MaxInt) * sigf_safe
            thru_rain = thru_rain + extra_rain_drain
            ldew_rain = MaxInt
         ENDIF

         ldew_rain = ldew_rain * sigf_safe
         ldew_snow = ldew_snow * sigf_safe

         ldew = ldew_rain + ldew_snow
         pinf = p0 - (thru_rain + thru_snow)

         pg_rain = (xsc_rain * sigf_safe + thru_rain) / deltim
         pg_snow = (xsc_snow * sigf_safe + thru_snow) / deltim
         qintr   = pinf / deltim

         qintr_rain = prc_rain + prl_rain + qflx_irrig_sprinkler - thru_rain / deltim
         qintr_snow = prc_snow + prl_snow - thru_snow / deltim

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max(tex_rain * sigf_safe + extra_rain_drain, 0._r8) / deltim
            qdrp_snow_tmp = max(tex_snow * sigf_safe, 0._r8) / deltim
            xsc_rain_tmp  = (xsc_rain * sigf_safe) / deltim
            xsc_snow_tmp  = (xsc_snow * sigf_safe) / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w = w - ldew - (pg_rain+pg_snow)*deltim
            IF (abs(w) > INTERCEPTION_BALANCE_TOL) THEN
               write(6,*) 'something wrong in interception code : '
               write(6,*) w, ldew, (pg_rain+pg_snow)*deltim
               CALL abort
            ENDIF

            CALL check_interception_balance('VIC', &
                 ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
                 qintr, qintr_rain, qintr_snow)
         ENDIF

      ELSE
         IF (deltim > 0._r8) THEN
            xsc_rain_tmp = ldew_rain / deltim
            xsc_snow_tmp = ldew_snow / deltim
         ENDIF
         pg_rain = prc_rain + prl_rain + qflx_irrig_sprinkler + ldew_rain/deltim
         pg_snow = prc_snow + prl_snow + ldew_snow/deltim

         ldew       = 0.
         ldew_rain  = 0.
         ldew_snow  = 0.
         qintr      = 0.
         qintr_rain = 0.
         qintr_snow = 0.
      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_VIC

   SUBROUTINE LEAF_interception_JULES(deltim,dewmx,forc_us,forc_vs,chil,sigf,lai,sai,tair,tleaf, &
                                       prc_rain,prc_snow,prl_rain,prl_snow,qflx_irrig_sprinkler,&
                                       ldew,ldew_rain,ldew_snow,z0m,hu,pg_rain,pg_snow,qintr,qintr_rain,qintr_snow,&
                                       qdrp_rain_out,qdrp_snow_out,xsc_rain_out,xsc_snow_out)
   !DESCRIPTION
   !===========
      ! Official JULES canopy interception scheme
      ! Rain: Rutter (1971) penetration model (sieve_jls_mod.F90)
      ! Snow: Exponential saturation model with unloading (canopysnow_mod.F90)

   IMPLICIT NONE

   real(r8), intent(in)    :: deltim     !seconds in a time step [second]
   real(r8), intent(in)    :: dewmx      !maximum dew [mm] (unused in JULES; retained for interface compatibility)
   real(r8), intent(in)    :: forc_us    !wind speed [m/s]
   real(r8), intent(in)    :: forc_vs    !wind speed [m/s]
   real(r8), intent(in)    :: chil       !leaf angle distribution factor (unused in JULES)
   real(r8), intent(in)    :: prc_rain   !convective rainfall [mm/s]
   real(r8), intent(in)    :: prc_snow   !convective snowfall [mm/s]
   real(r8), intent(in)    :: prl_rain   !large-scale rainfall [mm/s]
   real(r8), intent(in)    :: prl_snow   !large-scale snowfall [mm/s]
   real(r8), intent(in)    :: qflx_irrig_sprinkler !irrigation and sprinkler water flux [mm/s]
   real(r8), intent(in)    :: sigf       !fraction of veg cover, excluding snow-covered veg [-]
   real(r8), intent(in)    :: lai        !leaf area index [-]
   real(r8), intent(in)    :: sai        !stem area index [-]
   real(r8), intent(in)    :: tair       !air temperature [K]
   real(r8), intent(inout) :: tleaf      !sunlit canopy leaf temperature [K] (read-only in JULES)

   real(r8), intent(inout) :: ldew       !depth of water on foliage [mm]
   real(r8), intent(inout) :: ldew_rain  !depth of liquid on foliage [mm]
   real(r8), intent(inout) :: ldew_snow  !depth of solid on foliage [mm]
   real(r8), intent(in)    :: z0m        !roughness length (unused in JULES)
   real(r8), intent(in)    :: hu         !forcing height of U (unused in JULES)

   real(r8), intent(out)   :: pg_rain    !rainfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out)   :: pg_snow    !snowfall onto ground including canopy runoff [kg/(m2 s)]
   real(r8), intent(out)   :: qintr      !interception [kg/(m2 s)]
   real(r8), intent(out)   :: qintr_rain !rainfall interception (mm h2o/s)
   real(r8), intent(out)   :: qintr_snow !snowfall interception (mm h2o/s)
   real(r8), intent(out), optional :: qdrp_rain_out, qdrp_snow_out
   real(r8), intent(out), optional :: xsc_rain_out, xsc_snow_out

   ! Local variables
   real(r8)                :: snowinterceptfact    ! Snow interception efficiency (0.7)
   real(r8)                :: snowunloadfact       ! Snow unloading factor due to melt (0.4)
   real(r8)                :: unload_rate_cnst     ! Constant background unloading rate [s^-1]
   real(r8)                :: unload_rate_u        ! Wind-dependent unloading rate [s^-1/(m/s)]
   real(r8)                :: unload_backgrnd      ! Total background unloading rate [s^-1]
   real(r8)                :: Wind                 ! Wind speed [m/s]
   real(r8)                :: area                 ! Precipitation area fraction
   real(r8)                :: can_cpy_rain         ! Canopy capacity for rain [mm]
   real(r8)                :: can_cpy_snow         ! Canopy capacity for snow [mm]
   real(r8)                :: r_rain               ! Rain rate [mm/s] (clamped, non-negative)
   real(r8)                :: r_snow               ! Snow rate [mm/s] (clamped, non-negative)
   real(r8)                :: can_ratio            ! Canopy saturation ratio (can_wcnt/can_cpy)
   real(r8)                :: aexp                 ! Exponential term in Rutter model
   real(r8)                :: tfall_rain           ! Rain throughfall [mm/s]
   real(r8)                :: tfall_snow           ! Snow throughfall [mm/s]
   real(r8)                :: intercept_rain       ! Rain interception in timestep [mm]
   real(r8)                :: intercept_snow       ! Snow interception in timestep [mm]
   real(r8)                :: unload_snow          ! Snow unloading in timestep [mm]
   real(r8)                :: melt_rate            ! Canopy snow melt rate [mm/s]
   real(r8)                :: melt_factor          ! Dimensionless melt energy ratio: CICE/(DENICE*HFUS)
   real(r8)                :: frz_factor           ! Dimensionless freeze energy ratio: CWAT/(DENH2O*HFUS)
   real(r8)                :: smallp               ! Small positive number
   real(r8)                :: lsai_l               ! total LAI+SAI (local)
   real(r8)                :: p0_l, ppc_l, ppl_l   ! precipitation sums (local)
   real(r8)                :: w_l                  ! mass balance check variable (local)
   real(r8)                :: ldew_frzc            ! freezing water amount
   real(r8)                :: xsc_rain, xsc_snow   ! excess water drained after phase change
   real(r8)                :: rain_ovf, snow_ovf   ! post-interception overflow [mm]
   real(r8)                :: sigf_safe            ! safe vegetation fraction (>= 0.01)
   real(r8)                :: thru_rain, thru_snow ! grid-scale throughfall [mm]
   real(r8)                :: qdrp_rain_tmp, qdrp_snow_tmp, xsc_rain_tmp, xsc_snow_tmp

      qdrp_rain_tmp = 0._r8
      qdrp_snow_tmp = 0._r8
      xsc_rain_tmp  = 0._r8
      xsc_snow_tmp  = 0._r8

      IF (lai+sai > 1e-6 .AND. sigf > 1.e-6) THEN
         lsai_l = lai + sai

         r_rain = MAX(0.0_r8, prc_rain + prl_rain + qflx_irrig_sprinkler)
         r_snow = MAX(0.0_r8, prc_snow + prl_snow)

         ldew_rain = MAX(0.0_r8, ldew_rain)
         ldew_snow = MAX(0.0_r8, ldew_snow)

         snowinterceptfact = 0.7
         snowunloadfact    = 0.4
         unload_rate_cnst  = 2.31e-6
         unload_rate_u     = 5.56e-7
         Wind = SQRT(forc_us**2 + forc_vs**2)
         unload_backgrnd   = unload_rate_cnst + unload_rate_u * Wind
         can_cpy_snow      = 4.4 * lsai_l
         can_cpy_rain      = 0.1 * lsai_l
         smallp = EPSILON(1.0_r8)

         p0_l  = (r_rain + r_snow) * deltim
         ppc_l = MAX(0.0_r8, prc_rain + prc_snow) * deltim
         ppl_l = p0_l - ppc_l
         ppl_l = MAX(0.0_r8, ppl_l)

         IF (p0_l > 1.e-8) THEN
            area = (0.1*ppc_l + 1.0*ppl_l) / p0_l
            area = max(0.1, min(1.0, area))
         ELSE
            area = 1.0
         ENDIF

         ldew = ldew_rain + ldew_snow
         w_l = ldew + p0_l

         sigf_safe = max(sigf, 0.01_r8)
         ldew_rain = ldew_rain / sigf_safe
         ldew_snow = ldew_snow / sigf_safe

         melt_factor = CICE / (DENICE * HFUS)
         frz_factor  = CWAT / (DENH2O * HFUS)

         IF (tleaf > tfrz) THEN
            IF (ldew_snow > 1.e-8) THEN
               melt_rate = MIN(ldew_snow/deltim, &
                    (tleaf - tfrz) * melt_factor * ldew_snow / deltim)
               melt_rate = MAX(melt_rate, 0.0_r8)
               ldew_snow = ldew_snow - melt_rate * deltim
               ldew_snow = MAX(ldew_snow, 0.0_r8)
               ldew_rain = ldew_rain + melt_rate * deltim
            ELSE
               melt_rate = 0.0_r8
            ENDIF
         ELSE
            IF (ldew_rain > 1.e-8) THEN
               ldew_frzc = MIN(ldew_rain, &
                    (tfrz - tleaf) * frz_factor * ldew_rain)
               ldew_frzc = MAX(ldew_frzc, 0.0_r8)
               ldew_snow = ldew_snow + ldew_frzc
               ldew_rain = ldew_rain - ldew_frzc
               ldew_rain = MAX(ldew_rain, 0.0_r8)
            ENDIF
            melt_rate = 0.0_r8
         ENDIF

         xsc_rain = 0.0
         xsc_snow = 0.0
         IF (ldew_rain > can_cpy_rain) THEN
            xsc_rain  = ldew_rain - can_cpy_rain
            ldew_rain = can_cpy_rain
         ENDIF
         IF (ldew_snow > can_cpy_snow) THEN
            xsc_snow  = ldew_snow - can_cpy_snow
            ldew_snow = can_cpy_snow
         ENDIF

         IF (can_cpy_rain > 0.0 .AND. r_rain > smallp) THEN
            aexp = exp(max(-50.0_r8, -area * can_cpy_rain / (r_rain * deltim)))

            can_ratio = ldew_rain / can_cpy_rain
            can_ratio = MAX(0.0, MIN(can_ratio, 1.0))

            tfall_rain = r_rain * ((1.0 - can_ratio) * aexp + can_ratio)
         ELSE
            tfall_rain = r_rain
         ENDIF

         intercept_rain = (r_rain - tfall_rain) * deltim
         ldew_rain = ldew_rain + intercept_rain

         rain_ovf = 0.0_r8
         IF (ldew_rain > can_cpy_rain) THEN
            rain_ovf   = ldew_rain - can_cpy_rain
            tfall_rain = tfall_rain + rain_ovf / deltim
            ldew_rain  = can_cpy_rain
         ENDIF

         unload_snow = snowunloadfact * melt_rate * deltim &
                     + unload_backgrnd * ldew_snow * deltim
         unload_snow = MAX(MIN(unload_snow, ldew_snow), 0.0)
         ldew_snow   = ldew_snow - unload_snow

         snow_ovf = 0.0_r8
         IF (r_snow > smallp) THEN
            intercept_snow = snowinterceptfact * (can_cpy_snow - ldew_snow) * &
                             (1.0 - EXP(MAX(-50.0_r8, -r_snow * deltim / can_cpy_snow)))
            intercept_snow = MAX(0.0, intercept_snow)

            ldew_snow = ldew_snow + intercept_snow
            tfall_snow = r_snow - intercept_snow / deltim + unload_snow / deltim

            IF (ldew_snow > can_cpy_snow) THEN
               snow_ovf   = ldew_snow - can_cpy_snow
               tfall_snow = tfall_snow + snow_ovf / deltim
               ldew_snow  = can_cpy_snow
            ENDIF
         ELSE
            intercept_snow = 0.0
            tfall_snow = r_snow + unload_snow / deltim
         ENDIF

         thru_rain = (tfall_rain * deltim + xsc_rain) * sigf_safe + r_rain * deltim * (1.0 - sigf_safe)
         thru_snow = (tfall_snow * deltim + xsc_snow) * sigf_safe + r_snow * deltim * (1.0 - sigf_safe)

         pg_rain = thru_rain / deltim
         pg_snow = thru_snow / deltim

         ldew_rain = ldew_rain * sigf_safe
         ldew_snow = ldew_snow * sigf_safe

         ldew = ldew_rain + ldew_snow
         qintr = (p0_l - thru_rain - thru_snow) / deltim

         qintr_rain = r_rain - pg_rain
         qintr_snow = r_snow - pg_snow

         IF (deltim > 0._r8) THEN
            qdrp_rain_tmp = max((rain_ovf + xsc_rain) * sigf_safe, 0._r8) / deltim
            qdrp_snow_tmp = max((unload_snow + snow_ovf + xsc_snow) * sigf_safe, 0._r8) / deltim
         ENDIF

         IF (DEF_USE_CoLMDEBUG) THEN
            w_l = w_l - ldew - (pg_rain + pg_snow) * deltim
            IF (abs(w_l) > 1.e-6) THEN
               write(6,*) 'JULES interception mass balance error: ', w_l
               write(6,*) 'ldew=', ldew, ' pg*dt=', (pg_rain+pg_snow)*deltim
               CALL abort
            ENDIF

            CALL check_interception_balance('JULES', &
                 ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
                 qintr, qintr_rain, qintr_snow)
         ENDIF
      ELSE
         IF (deltim > 0._r8) THEN
            xsc_rain_tmp = max(0.0_r8, ldew_rain) / deltim
            xsc_snow_tmp = max(0.0_r8, ldew_snow) / deltim
         ENDIF
         pg_rain = MAX(0.0_r8, prc_rain + prl_rain + qflx_irrig_sprinkler) + ldew_rain/deltim
         pg_snow = MAX(0.0_r8, prc_snow + prl_snow) + ldew_snow/deltim

         ldew       = 0.
         ldew_rain  = 0.
         ldew_snow  = 0.
         qintr      = 0.
         qintr_rain = 0.
         qintr_snow = 0.
      ENDIF

      IF (present(qdrp_rain_out)) qdrp_rain_out = qdrp_rain_tmp
      IF (present(qdrp_snow_out)) qdrp_snow_out = qdrp_snow_tmp
      IF (present(xsc_rain_out))  xsc_rain_out  = xsc_rain_tmp
      IF (present(xsc_snow_out))  xsc_snow_out  = xsc_snow_tmp

   END SUBROUTINE LEAF_interception_JULES

   SUBROUTINE check_interception_balance(scheme_name, &
         ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
         qintr, qintr_rain, qintr_snow)

      character(len=*), intent(in) :: scheme_name
      real(r8), intent(in) :: ldew, ldew_rain, ldew_snow
      real(r8), intent(in) :: pg_rain, pg_snow
      real(r8), intent(in) :: qintr, qintr_rain, qintr_snow

      IF (abs(ldew - (ldew_rain + ldew_snow)) > INTERCEPTION_BALANCE_TOL) THEN
         write(6,*) 'Component consistency error in ', scheme_name, ':'
         write(6,*) 'ldew=', ldew, ' ldew_rain+ldew_snow=', ldew_rain+ldew_snow
         write(6,*) 'diff=', ldew - (ldew_rain + ldew_snow)
         CALL abort
      ENDIF

      IF (ldew < -INTERCEPTION_BALANCE_TOL .or. &
          ldew_rain < -INTERCEPTION_BALANCE_TOL .or. &
          ldew_snow < -INTERCEPTION_BALANCE_TOL .or. &
          pg_rain < -INTERCEPTION_BALANCE_TOL .or. &
          pg_snow < -INTERCEPTION_BALANCE_TOL) THEN
         write(6,*) 'Negative value error in ', scheme_name, ':'
         write(6,*) 'ldew=', ldew, ' ldew_rain=', ldew_rain, ' ldew_snow=', ldew_snow
         write(6,*) 'pg_rain=', pg_rain, ' pg_snow=', pg_snow
         CALL abort
      ENDIF

      IF (abs(qintr - (qintr_rain + qintr_snow)) > INTERCEPTION_BALANCE_TOL) THEN
         write(6,*) 'Flux consistency error in ', scheme_name, ':'
         write(6,*) 'qintr=', qintr, ' qintr_rain+qintr_snow=', qintr_rain+qintr_snow
         write(6,*) 'diff=', qintr - (qintr_rain + qintr_snow)
         CALL abort
      ENDIF

   END SUBROUTINE check_interception_balance

END MODULE MOD_LeafInterception_Schemes
