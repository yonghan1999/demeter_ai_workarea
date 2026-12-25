use crate::error::Result;

/// A typed, ordered pipeline. Each handler consumes the previous result.
/// An error stops execution. A replay may return from the use case at a stage boundary.
pub struct BusinessChainExecutor<T>(T);

impl<T> BusinessChainExecutor<T> {
    pub fn start(input: T) -> Self {
        Self(input)
    }

    pub fn handle<U>(
        self,
        handler: impl FnOnce(T) -> Result<U>,
    ) -> Result<BusinessChainExecutor<U>> {
        handler(self.0).map(BusinessChainExecutor)
    }

    pub async fn run<U>(
        self,
        handler: impl AsyncFnOnce(T) -> Result<U>,
    ) -> Result<BusinessChainExecutor<U>> {
        handler(self.0).await.map(BusinessChainExecutor)
    }

    pub fn into_inner(self) -> T {
        self.0
    }

    pub fn finish<U>(self, map: impl FnOnce(T) -> U) -> U {
        map(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    #[tokio::test]
    async fn ordered_handlers_stop_on_error() {
        let mut seen = Vec::new();
        let result = async {
            BusinessChainExecutor::start(1)
                .handle(|n| {
                    seen.push(n);
                    Ok(n + 1)
                })?
                .run(async |n| {
                    seen.push(n);
                    Err::<i32, _>(Error::Internal)
                })
                .await?
                .handle(|n| {
                    seen.push(n);
                    Ok(())
                })
        }
        .await;
        assert!(result.is_err());
        assert_eq!(seen, [1, 2]);
    }
}
