use super::{NativeGisError, NativeGisErrorCode};
use crate::runtime::NativeGisRuntime;
use insar_core::{
    coordinate_decimal_places, format_coordinate_pair, round_coordinate, ValidatedCoordinateInput,
};
use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_void};

type ProjContext = *mut c_void;
type ProjObject = *mut c_void;
type ProjOperationFactoryContext = *mut c_void;
type ProjObjList = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct ProjCoord {
    x: f64,
    y: f64,
    z: f64,
    t: f64,
}

type ProjCreate = unsafe extern "C" fn(ProjContext, *const c_char) -> ProjObject;
type ProjDestroy = unsafe extern "C" fn(ProjObject) -> ProjObject;
type ProjTrans = unsafe extern "C" fn(ProjObject, c_int, ProjCoord) -> ProjCoord;
type ProjGetName = unsafe extern "C" fn(ProjObject) -> *const c_char;
type ProjGetAccuracy = unsafe extern "C" fn(ProjContext, ProjObject) -> c_double;
type ProjAsProjjson =
    unsafe extern "C" fn(ProjContext, ProjObject, *const *const c_char) -> *const c_char;
type ProjCreateOperationFactoryContext =
    unsafe extern "C" fn(ProjContext, *const c_char) -> ProjOperationFactoryContext;
type ProjOperationFactoryContextDestroy = unsafe extern "C" fn(ProjOperationFactoryContext);
type ProjOperationFactoryContextSetDesiredAccuracy =
    unsafe extern "C" fn(ProjContext, ProjOperationFactoryContext, c_double);
type ProjOperationFactoryContextSetAreaOfInterest = unsafe extern "C" fn(
    ProjContext,
    ProjOperationFactoryContext,
    c_double,
    c_double,
    c_double,
    c_double,
);
type ProjOperationFactoryContextSetSpatialCriterion =
    unsafe extern "C" fn(ProjContext, ProjOperationFactoryContext, c_int);
type ProjOperationFactoryContextSetGridAvailabilityUse =
    unsafe extern "C" fn(ProjContext, ProjOperationFactoryContext, c_int);
type ProjOperationFactoryContextSetAllowBallparkTransformations =
    unsafe extern "C" fn(ProjContext, ProjOperationFactoryContext, c_int);
type ProjOperationFactoryContextSetDiscardSuperseded =
    unsafe extern "C" fn(ProjContext, ProjOperationFactoryContext, c_int);
type ProjCreateOperations = unsafe extern "C" fn(
    ProjContext,
    ProjObject,
    ProjObject,
    ProjOperationFactoryContext,
) -> ProjObjList;
type ProjListGetCount = unsafe extern "C" fn(ProjObjList) -> c_int;
type ProjListGet = unsafe extern "C" fn(ProjContext, ProjObjList, c_int) -> ProjObject;
type ProjListDestroy = unsafe extern "C" fn(ProjObjList);
type ProjGetSuggestedOperation =
    unsafe extern "C" fn(ProjContext, ProjObjList, c_int, ProjCoord) -> c_int;
type ProjCoordOperationHasBallparkTransformation =
    unsafe extern "C" fn(ProjContext, ProjObject) -> c_int;
type ProjCoordOperationRequiresPerCoordinateInputTime =
    unsafe extern "C" fn(ProjContext, ProjObject) -> c_int;
type ProjCoordOperationIsInstantiable = unsafe extern "C" fn(ProjContext, ProjObject) -> c_int;
type ProjGetAreaOfUse = unsafe extern "C" fn(
    ProjContext,
    ProjObject,
    *mut c_double,
    *mut c_double,
    *mut c_double,
    *mut c_double,
    *mut *const c_char,
) -> c_int;

const PJ_FWD: c_int = 1;
const PROJ_SPATIAL_CRITERION_STRICT_CONTAINMENT: c_int = 0;
const PROJ_GRID_AVAILABILITY_DISCARD_OPERATION_IF_MISSING_GRID: c_int = 1;

struct ProjObjectGuard {
    raw: ProjObject,
    destroy: ProjDestroy,
}

impl ProjObjectGuard {
    fn new(raw: ProjObject, destroy: ProjDestroy) -> Result<Self, NativeGisError> {
        if raw.is_null() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::CoordinateTransformFailed,
                "PROJ 无法创建坐标操作对象",
            ));
        }
        Ok(Self { raw, destroy })
    }
}

impl Drop for ProjObjectGuard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { (self.destroy)(self.raw) };
        }
    }
}

struct ProjOperationFactoryContextGuard {
    raw: ProjOperationFactoryContext,
    destroy: ProjOperationFactoryContextDestroy,
}

impl ProjOperationFactoryContextGuard {
    fn new(
        raw: ProjOperationFactoryContext,
        destroy: ProjOperationFactoryContextDestroy,
    ) -> Result<Self, NativeGisError> {
        if raw.is_null() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::CoordinateTransformFailed,
                "PROJ 无法创建操作工厂上下文",
            ));
        }
        Ok(Self { raw, destroy })
    }
}

impl Drop for ProjOperationFactoryContextGuard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { (self.destroy)(self.raw) };
        }
    }
}

struct ProjObjListGuard {
    raw: ProjObjList,
    destroy: ProjListDestroy,
}

impl ProjObjListGuard {
    fn new(raw: ProjObjList, destroy: ProjListDestroy) -> Result<Self, NativeGisError> {
        if raw.is_null() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::CoordinateTransformationRequired,
                "PROJ 没有返回满足条件的坐标操作",
            ));
        }
        Ok(Self { raw, destroy })
    }
}

impl Drop for ProjObjListGuard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { (self.destroy)(self.raw) };
        }
    }
}

fn copy_proj_string(pointer: *const c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn area_contains_point(
    west: f64,
    south: f64,
    east: f64,
    north: f64,
    longitude: f64,
    latitude: f64,
) -> bool {
    if ![west, south, east, north, longitude, latitude]
        .iter()
        .all(|value| value.is_finite())
        || !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
        || latitude < south
        || latitude > north
    {
        return false;
    }
    if west <= east {
        longitude >= west && longitude <= east
    } else {
        longitude >= west || longitude <= east
    }
}

pub(crate) fn transform_coordinate(
    runtime: &NativeGisRuntime,
    request: &ValidatedCoordinateInput,
) -> Result<Value, NativeGisError> {
    if request.source_crs == request.target_crs {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::CoordinateInputInvalid,
            "同 CRS 恒等转换应在宿主层处理",
        ));
    }
    let context = runtime.create_proj_context()?;
    unsafe {
        let create_crs = *runtime.proj_symbol::<ProjCreate>(b"proj_create\0")?;
        let destroy = *runtime.proj_symbol::<ProjDestroy>(b"proj_destroy\0")?;
        let trans = *runtime.proj_symbol::<ProjTrans>(b"proj_trans\0")?;
        let get_name = *runtime.proj_symbol::<ProjGetName>(b"proj_get_name\0")?;
        let get_accuracy =
            *runtime.proj_symbol::<ProjGetAccuracy>(b"proj_coordoperation_get_accuracy\0")?;
        let as_projjson = *runtime.proj_symbol::<ProjAsProjjson>(b"proj_as_projjson\0")?;
        let create_factory = *runtime.proj_symbol::<ProjCreateOperationFactoryContext>(
            b"proj_create_operation_factory_context\0",
        )?;
        let destroy_factory = *runtime.proj_symbol::<ProjOperationFactoryContextDestroy>(
            b"proj_operation_factory_context_destroy\0",
        )?;
        let set_desired_accuracy = *runtime
            .proj_symbol::<ProjOperationFactoryContextSetDesiredAccuracy>(
                b"proj_operation_factory_context_set_desired_accuracy\0",
            )?;
        let set_area_of_interest = *runtime
            .proj_symbol::<ProjOperationFactoryContextSetAreaOfInterest>(
                b"proj_operation_factory_context_set_area_of_interest\0",
            )?;
        let set_spatial_criterion = *runtime
            .proj_symbol::<ProjOperationFactoryContextSetSpatialCriterion>(
                b"proj_operation_factory_context_set_spatial_criterion\0",
            )?;
        let set_grid_availability_use = *runtime
            .proj_symbol::<ProjOperationFactoryContextSetGridAvailabilityUse>(
            b"proj_operation_factory_context_set_grid_availability_use\0",
        )?;
        let set_allow_ballpark = *runtime
            .proj_symbol::<ProjOperationFactoryContextSetAllowBallparkTransformations>(
            b"proj_operation_factory_context_set_allow_ballpark_transformations\0",
        )?;
        let set_discard_superseded = *runtime
            .proj_symbol::<ProjOperationFactoryContextSetDiscardSuperseded>(
                b"proj_operation_factory_context_set_discard_superseded\0",
            )?;
        let create_operations =
            *runtime.proj_symbol::<ProjCreateOperations>(b"proj_create_operations\0")?;
        let list_get_count = *runtime.proj_symbol::<ProjListGetCount>(b"proj_list_get_count\0")?;
        let list_get = *runtime.proj_symbol::<ProjListGet>(b"proj_list_get\0")?;
        let list_destroy = *runtime.proj_symbol::<ProjListDestroy>(b"proj_list_destroy\0")?;
        let get_suggested_operation =
            *runtime.proj_symbol::<ProjGetSuggestedOperation>(b"proj_get_suggested_operation\0")?;
        let has_ballpark = *runtime.proj_symbol::<ProjCoordOperationHasBallparkTransformation>(
            b"proj_coordoperation_has_ballpark_transformation\0",
        )?;
        let requires_time = *runtime
            .proj_symbol::<ProjCoordOperationRequiresPerCoordinateInputTime>(
                b"proj_coordoperation_requires_per_coordinate_input_time\0",
            )?;
        let is_instantiable = *runtime.proj_symbol::<ProjCoordOperationIsInstantiable>(
            b"proj_coordoperation_is_instantiable\0",
        )?;
        let get_area_of_use =
            *runtime.proj_symbol::<ProjGetAreaOfUse>(b"proj_get_area_of_use\0")?;

        let source_c = CString::new(request.source_crs.as_epsg()).map_err(|_| {
            NativeGisError::contract(
                NativeGisErrorCode::CoordinateCrsUnsupported,
                "源 CRS 字符串无效",
            )
        })?;
        let target_c = CString::new(request.target_crs.as_epsg()).map_err(|_| {
            NativeGisError::contract(
                NativeGisErrorCode::CoordinateCrsUnsupported,
                "目标 CRS 字符串无效",
            )
        })?;
        let source = ProjObjectGuard::new(create_crs(context.raw(), source_c.as_ptr()), destroy)
            .map_err(|error| {
                NativeGisError::contract(
                    NativeGisErrorCode::CoordinateCrsUnavailable,
                    format!("PROJ 无法加载源 CRS: {}", error),
                )
            })?;
        let target = ProjObjectGuard::new(create_crs(context.raw(), target_c.as_ptr()), destroy)
            .map_err(|error| {
                NativeGisError::contract(
                    NativeGisErrorCode::CoordinateCrsUnavailable,
                    format!("PROJ 无法加载目标 CRS: {}", error),
                )
            })?;

        let input_coord = ProjCoord {
            // EPSG:4326/4490 official axis order is latitude, longitude.
            x: request.latitude,
            y: request.longitude,
            z: 0.0,
            t: f64::INFINITY,
        };
        let build_operations = |with_accuracy: bool| -> Result<ProjObjListGuard, NativeGisError> {
            let factory = ProjOperationFactoryContextGuard::new(
                create_factory(context.raw(), std::ptr::null()),
                destroy_factory,
            )?;
            if with_accuracy {
                set_desired_accuracy(
                    context.raw(),
                    factory.raw,
                    request.input.requested_precision_m,
                );
            }
            // A punctual AOI plus strict containment prevents a regional operation
            // from being selected merely because its bounding box touches the point.
            set_area_of_interest(
                context.raw(),
                factory.raw,
                request.longitude,
                request.latitude,
                request.longitude,
                request.latitude,
            );
            set_spatial_criterion(
                context.raw(),
                factory.raw,
                PROJ_SPATIAL_CRITERION_STRICT_CONTAINMENT,
            );
            set_grid_availability_use(
                context.raw(),
                factory.raw,
                PROJ_GRID_AVAILABILITY_DISCARD_OPERATION_IF_MISSING_GRID,
            );
            set_allow_ballpark(context.raw(), factory.raw, 0);
            set_discard_superseded(context.raw(), factory.raw, 1);
            ProjObjListGuard::new(
                create_operations(context.raw(), source.raw, target.raw, factory.raw),
                list_destroy,
            )
        };
        let diagnose_no_operation = || -> NativeGisError {
            let diagnostic = match build_operations(false) {
                Ok(operations) => operations,
                Err(_) => {
                    return NativeGisError::contract(
                        NativeGisErrorCode::CoordinateTransformationRequired,
                        "PROJ 没有满足请求精度的非 ballpark 转换操作",
                    )
                }
            };
            let count = list_get_count(diagnostic.raw);
            let mut saw_epoch_required = false;
            let mut saw_accuracy_unknown = false;
            for index in 0..count {
                let operation = match ProjObjectGuard::new(
                    list_get(context.raw(), diagnostic.raw, index),
                    destroy,
                ) {
                    Ok(operation) => operation,
                    Err(_) => continue,
                };
                if is_instantiable(context.raw(), operation.raw) != 1
                    || has_ballpark(context.raw(), operation.raw) != 0
                {
                    continue;
                }
                if requires_time(context.raw(), operation.raw) != 0 {
                    saw_epoch_required = true;
                    continue;
                }
                let accuracy = get_accuracy(context.raw(), operation.raw);
                if !accuracy.is_finite() || accuracy < 0.0 {
                    saw_accuracy_unknown = true;
                }
            }
            if saw_epoch_required {
                return NativeGisError::contract(
                    NativeGisErrorCode::CoordinateEpochRequired,
                    "P0 不接受依赖历元的坐标转换操作",
                );
            }
            if saw_accuracy_unknown {
                return NativeGisError::contract(
                    NativeGisErrorCode::CoordinateAccuracyUnknown,
                    "PROJ 转换操作没有公布可审计的精度",
                );
            }
            NativeGisError::contract(
                NativeGisErrorCode::CoordinateTransformationRequired,
                "PROJ 没有满足请求精度的非 ballpark 转换操作",
            )
        };
        let operations = match build_operations(true) {
            Ok(operations) if list_get_count(operations.raw) > 0 => operations,
            Ok(_) => return Err(diagnose_no_operation()),
            Err(error) if error.code() == NativeGisErrorCode::CoordinateTransformationRequired => {
                return Err(diagnose_no_operation())
            }
            Err(error) => return Err(error),
        };
        let operation_count = list_get_count(operations.raw);
        let suggested = get_suggested_operation(context.raw(), operations.raw, PJ_FWD, input_coord);
        let order: Vec<i32> = if (0..operation_count).contains(&suggested) {
            std::iter::once(suggested)
                .chain((0..operation_count).filter(move |index| *index != suggested))
                .collect()
        } else {
            (0..operation_count).collect()
        };
        let mut selected: Option<(String, f64, f64, f64, f64, f64, ProjCoord)> = None;
        let mut saw_epoch_required = false;
        let mut saw_accuracy_unknown = false;
        let mut saw_transform_failed = false;
        for index in order {
            let operation =
                match ProjObjectGuard::new(list_get(context.raw(), operations.raw, index), destroy)
                {
                    Ok(operation) => operation,
                    Err(_) => continue,
                };
            if is_instantiable(context.raw(), operation.raw) != 1
                || has_ballpark(context.raw(), operation.raw) != 0
            {
                continue;
            }
            if requires_time(context.raw(), operation.raw) != 0 {
                saw_epoch_required = true;
                continue;
            }
            let accuracy = get_accuracy(context.raw(), operation.raw);
            if !accuracy.is_finite() || accuracy < 0.0 {
                saw_accuracy_unknown = true;
                continue;
            }
            if accuracy > request.input.requested_precision_m {
                continue;
            }
            let mut west = 0.0;
            let mut south = 0.0;
            let mut east = 0.0;
            let mut north = 0.0;
            let mut area_name = std::ptr::null();
            if get_area_of_use(
                context.raw(),
                operation.raw,
                &mut west,
                &mut south,
                &mut east,
                &mut north,
                &mut area_name,
            ) != 1
                || !area_contains_point(
                    west,
                    south,
                    east,
                    north,
                    request.longitude,
                    request.latitude,
                )
            {
                continue;
            }
            let Some(operation_name) = copy_proj_string(get_name(operation.raw)) else {
                continue;
            };
            let projjson_pointer = as_projjson(context.raw(), operation.raw, std::ptr::null());
            if copy_proj_string(projjson_pointer).is_none() {
                continue;
            }
            let output = trans(operation.raw, PJ_FWD, input_coord);
            if !output.x.is_finite()
                || !output.y.is_finite()
                || !(-90.0..=90.0).contains(&output.x)
                || !(-180.0..=180.0).contains(&output.y)
            {
                saw_transform_failed = true;
                continue;
            }
            selected = Some((operation_name, accuracy, west, south, east, north, output));
            break;
        }
        let (operation_name, operation_accuracy_m, west, south, east, north, output) = selected
            .ok_or_else(|| {
                if saw_epoch_required {
                    NativeGisError::contract(
                        NativeGisErrorCode::CoordinateEpochRequired,
                        "P0 不接受依赖历元的坐标转换操作",
                    )
                } else if saw_accuracy_unknown {
                    NativeGisError::contract(
                        NativeGisErrorCode::CoordinateAccuracyUnknown,
                        "PROJ 转换操作没有公布可审计的精度",
                    )
                } else if saw_transform_failed {
                    NativeGisError::contract(
                        NativeGisErrorCode::CoordinateTransformFailed,
                        "PROJ 返回了无效坐标",
                    )
                } else {
                    NativeGisError::contract(
                        NativeGisErrorCode::CoordinateTransformationRequired,
                        "PROJ 没有满足请求精度的非 ballpark 转换操作",
                    )
                }
            })?;

        let decimal_places = coordinate_decimal_places(
            request.input.requested_precision_m,
            operation_accuracy_m,
            output.x,
        );
        let formatted_longitude = round_coordinate(output.y, decimal_places);
        let formatted_latitude = round_coordinate(output.x, decimal_places);
        Ok(json!({
            "ok": true,
            "method": "proj_crs_to_crs",
            "basis": {
                "operation_name": operation_name,
                "operation_accuracy_m": operation_accuracy_m,
                "ballpark": false,
                "epoch_used": false,
                "proj_version": runtime.manifest().proj_version,
                "runtime_id": runtime.manifest().runtime_id,
                "runtime_manifest_sha256": runtime.manifest_sha256(),
                "area_of_use": {
                    "west_lon_degree": west,
                    "south_lat_degree": south,
                    "east_lon_degree": east,
                    "north_lat_degree": north
                }
            },
            "input": {
                "longitude": request.longitude,
                "latitude": request.latitude,
                "axis_order": request.input.source_axis_order.as_str()
            },
            "output": {
                "longitude": output.y,
                "latitude": output.x,
                "axis_order": request.input.target_axis_order.as_str(),
                "formatted": format_coordinate_pair(
                    formatted_longitude,
                    formatted_latitude,
                    request.input.target_axis_order,
                    decimal_places
                )
            },
            "requested_precision_m": request.input.requested_precision_m,
            "operation_accuracy_m": operation_accuracy_m,
            "ballpark": false,
            "epoch_used": false
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::LazyNativeGisEngine;
    use insar_core::{AgentCoordinateConvertInput, CoordinateAxisOrder, CoordinateFormat};

    #[test]
    fn area_containment_handles_world_and_antimeridian() {
        assert!(super::area_contains_point(
            -180.0, -90.0, 180.0, 90.0, 116.4, 31.8
        ));
        assert!(super::area_contains_point(
            170.0, -10.0, -170.0, 10.0, 180.0, 0.0
        ));
        assert!(super::area_contains_point(
            170.0, -10.0, -170.0, 10.0, -180.0, 0.0
        ));
        assert!(!super::area_contains_point(
            170.0, -10.0, -170.0, 10.0, 0.0, 0.0
        ));
    }

    #[test]
    #[ignore = "requires optional native GIS runtime to exercise the dynamic PROJ C ABI"]
    fn proj_cross_crs_native_abi_resolves_and_fails_closed() {
        use crate::NativeGisErrorCode;

        let engine = LazyNativeGisEngine::discover_product_for_coordinate();
        assert!(engine.is_discovered(), "native GIS runtime is required");
        let request = AgentCoordinateConvertInput {
            coordinate: ["116.4".to_owned(), "31.8".to_owned()],
            format: CoordinateFormat::Dd,
            source_crs: "EPSG:4326".to_owned(),
            source_axis_order: CoordinateAxisOrder::LonLat,
            target_crs: "EPSG:4490".to_owned(),
            target_axis_order: CoordinateAxisOrder::LonLat,
            requested_precision_m: 1.0,
        }
        .validate()
        .unwrap();
        match engine.convert_coordinate(&request) {
            Ok(result) => {
                assert_eq!(result["ok"], true);
                assert_eq!(result["method"], "proj_crs_to_crs");
                assert_eq!(result["ballpark"], false);
                assert_eq!(result["epoch_used"], false);
            }
            Err(error) => assert!(
                matches!(
                    error.code(),
                    NativeGisErrorCode::CoordinateTransformationRequired
                        | NativeGisErrorCode::CoordinateAccuracyUnknown
                        | NativeGisErrorCode::CoordinateEpochRequired
                ),
                "unexpected native coordinate failure: {error}"
            ),
        }
    }

    #[test]
    #[ignore = "requires optional native GIS runtime with an accurate non-ballpark EPSG:4326/4490 operation"]
    fn proj_cross_crs_returns_auditable_non_ballpark_operation() {
        let engine = LazyNativeGisEngine::discover_product_for_coordinate();
        assert!(engine.is_discovered(), "native GIS runtime is required");
        let request = AgentCoordinateConvertInput {
            coordinate: ["116.4".to_owned(), "31.8".to_owned()],
            format: CoordinateFormat::Dd,
            source_crs: "EPSG:4326".to_owned(),
            source_axis_order: CoordinateAxisOrder::LonLat,
            target_crs: "EPSG:4490".to_owned(),
            target_axis_order: CoordinateAxisOrder::LonLat,
            requested_precision_m: 1.0,
        }
        .validate()
        .unwrap();
        let result = engine.convert_coordinate(&request).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["method"], "proj_crs_to_crs");
        assert_eq!(result["ballpark"], false);
        assert_eq!(result["epoch_used"], false);
        assert!(result["basis"]["operation_name"].as_str().is_some());
        assert!(result["basis"]["area_of_use"].is_object());
        assert!(result["basis"]["runtime_manifest_sha256"]
            .as_str()
            .is_some_and(|value| value.len() == 64));
    }
}
