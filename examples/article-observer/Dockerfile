FROM python:3.13-slim-bookworm@sha256:f0fa218d5b06f9b9235024fa061cde2cb141f726de52134471053d2d9b5324a3

WORKDIR /app
COPY tests/contracts/requirements.txt tests/contracts/requirements-jetstream.txt tests/contracts/
RUN python -m pip install --no-cache-dir -r tests/contracts/requirements.txt \
    && python -m pip install --no-cache-dir --require-hashes -r tests/contracts/requirements-jetstream.txt
COPY tests/contracts/article_reader.py tests/contracts/
COPY contracts/schemas/nats-envelope-v1.json contracts/schemas/
COPY examples/article-observer/service.py examples/article-observer/observer_assignment.py examples/article-observer/
ENV PYTHONPATH=/app/tests/contracts:/app/examples/article-observer
USER 10001:10001
ENTRYPOINT ["python", "-PB", "examples/article-observer/service.py"]
