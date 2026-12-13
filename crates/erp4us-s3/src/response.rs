use aws_smithy_runtime_api::{
    box_error::BoxError,
    client::{
        interceptors::{Intercept, context::BeforeDeserializationInterceptorContextMut},
        runtime_components::RuntimeComponents,
    },
};
use aws_smithy_types::{body::SdkBody, config_bag::ConfigBag};
use http_body_util::Limited;

const METADATA_BODY_LIMIT: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) enum BoundResponse {
    Metadata,
    Object,
}

impl Intercept for BoundResponse {
    fn name(&self) -> &'static str {
        "erp4us-s3-response-limit"
    }

    fn modify_before_deserialization(
        &self,
        context: &mut BeforeDeserializationInterceptorContextMut<'_>,
        _: &RuntimeComponents,
        _: &mut ConfigBag,
    ) -> Result<(), BoxError> {
        let response = context.response_mut();
        if matches!(self, Self::Object) && response.status().is_success() {
            // Successful GET is streamed and bounded by Storage::get. Smithy
            // buffers the other response bodies before it parses them.
            return Ok(());
        }
        let body = std::mem::replace(response.body_mut(), SdkBody::taken());
        *response.body_mut() = SdkBody::from_body_1_x(Limited::new(body, METADATA_BODY_LIMIT));
        Ok(())
    }
}
