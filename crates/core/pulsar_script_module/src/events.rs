//! Which types an event's fields may have, and which handlers can take them.

use crate::types::Type;

/// Whether `ty` can be an event field (and so a handler parameter).
pub fn is_event_field_type(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool | Type::Int | Type::Float | Type::Str | Type::Entity | Type::Object(_)
    )
}

/// Why a handler cannot take an event: its parameters are not a prefix of
/// the event's fields.
#[derive(Debug, thiserror::Error)]
pub enum HandlerMismatch {
    #[error("the handler takes {handler} parameters, the event has {event} fields")]
    TooManyParameters { handler: usize, event: usize },
    #[error("parameter {index} is {param}, the event's field {index} is {field}")]
    TypeDiffers {
        index: usize,
        param: Type,
        field: Type,
    },
}

/// Check `handler_params` against an event's field types: they must be a
/// prefix of them.
pub fn check_handler(handler_params: &[Type], fields: &[Type]) -> Result<(), HandlerMismatch> {
    if handler_params.len() > fields.len() {
        return Err(HandlerMismatch::TooManyParameters {
            handler: handler_params.len(),
            event: fields.len(),
        });
    }
    for (i, (param, field)) in handler_params.iter().zip(fields).enumerate() {
        if param != field {
            return Err(HandlerMismatch::TypeDiffers {
                index: i,
                param: param.clone(),
                field: field.clone(),
            });
        }
    }
    Ok(())
}
