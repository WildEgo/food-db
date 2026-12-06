//! Maps service failures onto the shared [`ApiError`] envelope.
//!
//! The technical messages travel as log-only details; the client only sees the
//! translated, generic message for the error kind.

use db_common::error::ApiError;

use crate::services::{
    ingredients::{CreateIngredientError, UpdateIngredientError},
    remote::RemoteError,
};

impl From<CreateIngredientError> for ApiError {
    fn from(err: CreateIngredientError) -> Self {
        match err {
            CreateIngredientError::Invalid(msg) => ApiError::bad_request().with_detail(msg),
            CreateIngredientError::BarcodeExists(msg) => ApiError::conflict().with_detail(msg),
            CreateIngredientError::Db(err) => err.into(),
        }
    }
}

impl From<UpdateIngredientError> for ApiError {
    fn from(err: UpdateIngredientError) -> Self {
        match err {
            UpdateIngredientError::Invalid(msg) => ApiError::bad_request().with_detail(msg),
            UpdateIngredientError::NotFound(msg) => ApiError::not_found().with_detail(msg),
            UpdateIngredientError::BarcodeExists(msg) => ApiError::conflict().with_detail(msg),
            UpdateIngredientError::Db(err) => err.into(),
        }
    }
}

impl From<RemoteError> for ApiError {
    fn from(err: RemoteError) -> Self {
        match err {
            RemoteError::NotFound(msg) => ApiError::not_found().with_detail(msg),
            RemoteError::BadRequest(msg) => ApiError::bad_request().with_detail(msg),
            RemoteError::Unavailable(msg) => ApiError::service_unavailable().with_detail(msg),
            RemoteError::Upstream(msg) => ApiError::bad_gateway().with_detail(msg),
            RemoteError::Db(err) => err.into(),
        }
    }
}
