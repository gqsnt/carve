# What goes into a Carve build

| Tracked material | Origin and use | Release review |
|---|---|---|
| `tools/oracle/build.py` | Local differential-test generator. Checks the SHA-256 of `hl2sdk-css/game/shared/gamemovement.cpp` and selects movement definitions. Also reads Source SDK 2013 vector math and Momentum movement overrides from `scratch/ref_sdk`. | Review the adapter separately from the external inputs. Run only with locally authorized sources. |
| `tools/oracle/shim.hpp`, `body.hpp`, `driver.cpp` | Carve test harness providing engine services, body selection, test scenes and command I/O. The generator supplies the actual reference methods in the local build directory. | Only adapter sources are tracked. Never include the staged SDKs, generated includes, reference binary or private traces in a release. |
| `crates/carve-plugins/courses/*.zones` | 49 locally authored text files describing timing volumes, optional spawn poses and limits based on observations of local bhop maps. [The registry](../crates/carve-plugins/src/courses/local.rs) matches both name and BSP directory ID. Two compatible revisions share one definition, giving 50 entries. | These coordinates are compiled into the plugin. Review the files and map-specific permissions before distribution. They contain no BSP geometry, materials, audio or imported database dump. |
| `crates/carve-server/tests/golden/*.cin.hex` | Synthetic Carve regression inputs, stored as text. | Preserve the bytes when comparing platforms. Keep personal proof archives and demo clips private. |

## Keep local content separate

The renderer generates its own fallback materials and avatars. A local installation can supply BSPs, VPKs, embedded assets, model collision and lightmaps. Cooking, hashing or extracting any of these inputs does not grant distribution rights. Keep `LocalCache` private. The loader refuses to publish those entries via FastDL.

Community zone imports, SDK checkouts, operator keys, reports, player records and downloaded files are external inputs. Preserve source, revision and permission information with each private archive. Review any separately cleared content on its own terms. Use `python3 tools/qualify/hygiene.py` to check the tracked snapshot before preparing a clean public root. That check does not sanitize repository history.
