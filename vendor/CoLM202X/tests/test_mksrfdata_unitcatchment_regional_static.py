from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SOURCE = (ROOT / "mksrfdata/MKSRFDATA.F90").read_text(encoding="utf-8")


def test_unitcatchment_regional_build_runs_after_aggregation_and_frees_state() -> None:
    land2mwmo_idx = SOURCE.index("CALL land2mwmo_final")
    last_agg_idx = SOURCE.rindex("CALL Aggregation_")
    build_idx = SOURCE.index("CALL unitcatchment_regional_build")

    assert SOURCE.count("CALL unitcatchment_regional_build") == 1
    assert build_idx > last_agg_idx
    assert build_idx > land2mwmo_idx

    between = SOURCE[land2mwmo_idx:build_idx]
    assert "CALL mesh_free_mem" in between
    assert "CALL landelm%forc_free_mem" in between
    assert "CALL landpatch%forc_free_mem" in between
